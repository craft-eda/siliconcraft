//! The distribution of `x` and the failures of the fit on the kits, and the size of the waves
//! in the `.sclib`. Run with
//! `nix develop -c cargo nextest run -p sc-libbuild --run-ignored all fit_on_the_kits --no-capture`
//! (needs `SC_ASAP7` and `SC_SKY130_HD`, which `nix develop` sets).
#![allow(
    clippy::unwrap_used,
    clippy::print_stderr,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "a measurement that prints"
)]

use std::path::Path;

use craft_db::library::{Library, Table, WaveAbsent};

use crate::ccs::Edge;
use crate::{Built, FitKnobs, LibInputs, SourceFile};

/// The grid points of the edges, by why they have no solution.
#[derive(Default)]
struct Tally {
    pts: usize,
    bad_slope: usize,
    below: usize,
    ratios: Vec<f64>,
}

/// Counts the grid points of one edge: a slope that is not positive, and a ratio of the slopes
/// below the current source limit (and how far below).
fn causes(lib: &Library, edge: Edge, d: &Table, s: &Table, t: &mut Tally) {
    let (a, b, c) = crate::ccs::marks(&lib.thresholds, edge);
    let limit = (c - a) / b;
    let n = d.index_2.len();
    for (i, drow) in d.values.chunks(n).enumerate() {
        let trow: Vec<f64> = s.values[i * n..(i + 1) * n]
            .iter()
            .map(|v| v * lib.thresholds.slew_derate)
            .collect();
        for j in 0..n {
            let kd = crate::driver_fit::slope(&d.index_2, drow, j);
            let kt = crate::driver_fit::slope(&d.index_2, &trow, j);
            t.pts += 1;
            if !(kd > 0.0 && kt > 0.0) {
                t.bad_slope += 1;
            } else if kt / kd < limit {
                t.below += 1;
                t.ratios.push(kt / kd / limit);
            }
        }
    }
}

fn stats(name: &str, lib: &Library) {
    let mut xs: Vec<f64> = Vec::new();
    let (mut edges, mut fitted, mut failed, mut skipped) = (0, 0, 0, 0);
    let mut tally = Tally::default();
    let (mut cs, mut all_points) = (0_usize, 0_usize);
    let mut first = Vec::new();
    for m in &lib.masters {
        for a in &m.arcs {
            let t = &*a.tables;
            for (edge, d, s, w, why) in [
                (
                    Edge::Rise,
                    &t.cell_rise,
                    &t.rise_transition,
                    &t.rise_wave,
                    t.rise_wave_why,
                ),
                (
                    Edge::Fall,
                    &t.cell_fall,
                    &t.fall_transition,
                    &t.fall_wave,
                    t.fall_wave_why,
                ),
            ] {
                let Some(d) = d else { continue };
                edges += 1;
                if let Some(s) = s
                    .as_ref()
                    .filter(|s| s.values.len() == d.values.len() && d.index_2.len() > 1)
                {
                    causes(lib, edge, d, s, &mut tally);
                }
                match (w, why) {
                    (Some(_), _) => {
                        fitted += 1;
                        if let Some(s) = s
                            && let Ok(p) = crate::driver_fit::points(&lib.thresholds, edge, d, s)
                        {
                            cs += p.iter().filter(|e| e.constant_current()).count();
                            all_points += p.len();
                            xs.extend(p.iter().filter(|e| !e.constant_current()).map(|e| e.x));
                        }
                    }
                    (None, Some(WaveAbsent::FitNoSolution { slew, load })) => {
                        failed += 1;
                        if first.len() < 3 {
                            first.push(format!("{} slew {slew} load {load}", m.name));
                        }
                    }
                    _ => skipped += 1,
                }
            }
        }
    }
    xs.sort_by(f64::total_cmp);
    let (pts, bad_slope, below, mut ratios) =
        (tally.pts, tally.bad_slope, tally.below, tally.ratios);
    ratios.sort_by(f64::total_cmp);
    if !ratios.is_empty() {
        eprintln!(
            "{name}: grid points {pts}, slope not positive {bad_slope}, ratio below the limit {below} (ratio over limit p5 {:.3} p50 {:.3} p95 {:.3})",
            ratios[ratios.len() / 20],
            ratios[ratios.len() / 2],
            ratios[ratios.len() * 19 / 20]
        );
    }
    if xs.is_empty() {
        return;
    }
    let q = |p: f64| xs[((xs.len() - 1) as f64 * p) as usize];
    let share =
        |f: &dyn Fn(f64) -> bool| xs.iter().filter(|x| f(**x)).count() as f64 / xs.len() as f64;
    eprintln!(
        "{name}: arc edges {edges}, fitted {fitted} (coverage {:.4}), no solution {failed} (first {first:?}), skipped {skipped}; points {all_points}, constant current (clamped) {cs} ({:.3})",
        f64::from(fitted) / f64::from(edges),
        cs as f64 / all_points as f64
    );
    eprintln!(
        "{name}: x p1 {:.3} p5 {:.3} p25 {:.3} p50 {:.3} p75 {:.3} p95 {:.3} p99 {:.3}; share x < 1: {:.3}, x > 10: {:.3}, x >= 1e6: {:.3}",
        q(0.01),
        q(0.05),
        q(0.25),
        q(0.5),
        q(0.75),
        q(0.95),
        q(0.99),
        share(&|x| x < 1.0),
        share(&|x| x > 10.0),
        share(&|x| x >= 1e6),
    );
}

fn size(name: &str, b: &Built) {
    let mut l = b.library.clone();
    for m in &mut l.masters {
        for a in &mut m.arcs {
            let t = std::sync::Arc::make_mut(&mut a.tables);
            (t.rise_wave, t.fall_wave) = (None, None);
        }
    }
    let meta = craft_db::library::format::Meta {
        tool_version: "test".into(),
        input_paths: vec![],
    };
    let without = craft_db::library::format::encode(&l, [0; 32], &meta)
        .unwrap()
        .len();
    eprintln!(
        ".sclib {name}: {} bytes, {without} without waves, waves {} bytes ({:.1} %)",
        b.bytes.len(),
        b.bytes.len() - without,
        100.0 * (b.bytes.len() - without) as f64 / without as f64
    );
}

fn file(p: &Path) -> SourceFile {
    SourceFile {
        bytes: std::fs::read(p).unwrap(),
        path: p.display().to_string(),
    }
}

#[test]
#[ignore = "measurement on the kits; prints"]
fn fit_on_the_kits() {
    // ASAP7 RVT TT, the NLDM-only files as published.
    let a = craft_testdata::asap7();
    let groups = [
        "asap7sc7p5t_INVBUF_RVT_TT_nldm_220122.lib",
        "asap7sc7p5t_SIMPLE_RVT_TT_nldm_211120.lib",
        "asap7sc7p5t_AO_RVT_TT_nldm_211120.lib",
        "asap7sc7p5t_OA_RVT_TT_nldm_211120.lib",
        "asap7sc7p5t_SEQ_RVT_TT_nldm_220123.lib",
    ];
    let more: Vec<_> = groups[1..].iter().map(|g| file(&a.join(g))).collect();
    let inputs = LibInputs {
        liberty: file(&a.join(groups[0])),
        tech_lef: file(&a.join("asap7_tech_1x_201209.lef")),
        cell_lefs: vec![file(&a.join("asap7sc7p5t_28_R_1x_220121a.lef"))],
    };
    let b = crate::build_multi(&inputs, &more, &FitKnobs::default(), "test").unwrap();
    stats("asap7 rvt nldm", &b.library);
    size("asap7 rvt nldm", &b);
    // sky130 hd.
    let dir = craft_testdata::sky130_hd();
    let mut cells: Vec<_> = std::fs::read_dir(dir.join("cells"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "lef"))
        .collect();
    cells.sort();
    let inputs = LibInputs {
        liberty: file(&dir.join("sky130_fd_sc_hd__tt_025C_1v80.lib")),
        tech_lef: file(&dir.join("sky130_fd_sc_hd__nom.tlef")),
        cell_lefs: cells.iter().map(|p| file(p)).collect(),
    };
    let b = crate::build_with(&inputs, &FitKnobs::default(), "test").unwrap();
    stats("sky130 hd", &b.library);
    size("sky130 hd", &b);
}
