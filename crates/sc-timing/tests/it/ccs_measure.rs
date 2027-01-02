//! The CCS driver waveforms of the upstream ASAP7 `_ccs_` files against the tables of the same
//! files, and the size and build time of the library with and without them (needs `SC_ASAP7`
//! and `SC_ASAP7_CCS`; both from `nix develop`). Ignored: it prints the numbers of the design
//! page "Delay calculation" and takes minutes.
//!
//! `nix develop -c cargo nextest run -p sc-timing --run-ignored only ccs_measure -j1 --no-capture`
#![allow(
    clippy::unwrap_used,
    clippy::print_stderr,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::many_single_char_names,
    clippy::disallowed_methods,
    reason = "measurement code: the wall time of the library build is what it reports"
)]

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;

use craft_db::library::{DriverWaves, Library, Master, Table};
use craft_db::{LibSet, LoadedLib};
use sc_libbuild::{Built, FitKnobs, LibInputs, SourceFile, build_multi};
use sc_timing::delay::PackedLib;

const TECH: &str = "asap7_tech_1x_201209.lef";
const CELLS: &str = "asap7sc7p5t_28_R_1x_220121a.lef";
const GROUPS: [(&str, &str); 5] = [
    ("INVBUF", "220122"),
    ("SIMPLE", "211120"),
    ("AO", "211120"),
    ("OA", "211120"),
    ("SEQ", "220123"),
];

fn file(path: &std::path::Path) -> SourceFile {
    SourceFile {
        bytes: std::fs::read(path).unwrap(),
        path: path.display().to_string(),
    }
}

/// The RVT kit of one flavour (`nldm` or `ccs`) built as the corpus does.
pub(super) fn kit(flavour: &str, dir: &std::path::Path) -> (Built, f64) {
    let base = craft_testdata::asap7();
    let libs: Vec<SourceFile> = GROUPS
        .iter()
        .map(|(g, d)| file(&dir.join(format!("asap7sc7p5t_{g}_RVT_TT_{flavour}_{d}.lib"))))
        .collect();
    let inputs = LibInputs {
        liberty: libs[0].clone(),
        tech_lef: file(&base.join(TECH)),
        cell_lefs: vec![file(&base.join(CELLS))],
    };
    let t = Instant::now();
    let b = build_multi(&inputs, &libs[1..], &FitKnobs::default(), "measure").unwrap();
    (b, t.elapsed().as_secs_f64())
}

/// The cell class: the leading capital letters of the name.
fn class(name: &str) -> String {
    name.chars()
        .take_while(char::is_ascii_uppercase)
        .collect::<String>()
}

fn level(w: &DriverWaves, v: f64) -> usize {
    w.levels.iter().position(|l| (l - v).abs() < 1e-9).unwrap()
}

fn pct(sorted: &[f64], p: f64) -> f64 {
    sorted[((sorted.len() - 1) as f64 * p).round() as usize]
}

#[derive(Default)]
struct Stat {
    delay: Vec<f64>,
    slew: Vec<f64>,
    delay_ps: Vec<f64>,
    slew_ps: Vec<f64>,
}

fn row(name: &str, v: &mut [f64], ps: &mut [f64]) {
    v.sort_by(f64::total_cmp);
    ps.sort_by(f64::total_cmp);
    let mean = v.iter().sum::<f64>() / v.len() as f64;
    eprintln!(
        "    {name:5} n {:6}  rel %: mean {mean:+7.3} p5 {:+7.3} p50 {:+7.3} p95 {:+7.3} \
         max|.| {:7.3}   abs ps: p50 {:+7.3} max|.| {:7.3}",
        v.len(),
        pct(v, 0.05),
        pct(v, 0.5),
        pct(v, 0.95),
        v.iter().fold(0.0f64, |a, b| a.max(b.abs())),
        pct(ps, 0.5),
        ps.iter().fold(0.0f64, |a, b| a.max(b.abs())),
    );
}

fn compare(lib: &Library, th_hi_lo: impl Fn(bool) -> (f64, f64, f64), derate: f64) {
    let mut classes: BTreeMap<String, Stat> = BTreeMap::new();
    // The slew error by load index and by slew index of the grid, over all arcs.
    let mut by_load: BTreeMap<usize, Vec<f64>> = BTreeMap::new();
    let mut by_slew: BTreeMap<usize, Vec<f64>> = BTreeMap::new();
    let (mut with, mut without) = (0usize, 0usize);
    for m in &lib.masters {
        for a in &m.arcs {
            let t = &*a.tables;
            for (rise, wave, delay, slew) in [
                (true, &t.rise_wave, &t.cell_rise, &t.rise_transition),
                (false, &t.fall_wave, &t.cell_fall, &t.fall_transition),
            ] {
                let (Some(w), Some(d), Some(s)) = (wave, delay, slew) else {
                    if delay.is_some() {
                        without += 1;
                    }
                    continue;
                };
                with += 1;
                let (lo, out, hi) = th_hi_lo(rise);
                let n = w.levels.len();
                let (kl, ko, kh) = (level(w, lo), level(w, out), level(w, hi));
                let at = |t: &Table, i: usize, j: usize| t.values[i * t.index_2.len() + j];
                let mut points = Vec::new();
                for i in 0..w.slew.len() {
                    for j in 0..w.load.len() {
                        let base = (i * w.load.len() + j) * n;
                        let dc = w.time[base + ko] - w.reference[i];
                        let sc = (w.time[base + kh] - w.time[base + kl]).abs() / derate;
                        points.push((dc, at(d, i, j), sc, at(s, i, j)));
                        let e = 100.0 * (sc / at(s, i, j) - 1.0);
                        by_load.entry(j).or_default().push(e);
                        by_slew.entry(i).or_default().push(e);
                    }
                }
                for key in [class(&m.name), "ALL".to_owned()] {
                    let st = classes.entry(key).or_default();
                    for &(dc, dn, sc, sn) in &points {
                        st.delay.push(100.0 * (dc / dn - 1.0));
                        st.slew.push(100.0 * (sc / sn - 1.0));
                        st.delay_ps.push(dc - dn);
                        st.slew_ps.push(sc - sn);
                    }
                }
            }
        }
    }
    for (name, map) in [("load", &mut by_load), ("slew", &mut by_slew)] {
        for (k, v) in map.iter_mut() {
            v.sort_by(f64::total_cmp);
            let mean = v.iter().sum::<f64>() / v.len() as f64;
            eprintln!(
                "  slew error rel % by {name} index {k}: mean {mean:+.3} p50 {:+.3} p95 {:+.3}",
                pct(v, 0.5),
                pct(v, 0.95)
            );
        }
    }
    eprintln!("  arc edges with a CCS wave {with}, without {without}");
    for (c, mut s) in classes {
        eprintln!("  class {c}");
        row("delay", &mut s.delay, &mut s.delay_ps);
        row("slew", &mut s.slew, &mut s.slew_ps);
    }
}

fn thresholds(lib: &Library) -> impl Fn(bool) -> (f64, f64, f64) {
    let t = lib.thresholds;
    move |rise| {
        if rise {
            (
                t.slew_lower_rise_pct / 100.0,
                t.output_rise_pct / 100.0,
                t.slew_upper_rise_pct / 100.0,
            )
        } else {
            (
                1.0 - t.slew_lower_fall_pct / 100.0,
                1.0 - t.output_fall_pct / 100.0,
                1.0 - t.slew_upper_fall_pct / 100.0,
            )
        }
    }
}

fn packed(lib: &Library) -> (usize, usize, f64, Vec<String>) {
    let m: &Vec<Master> = &lib.masters;
    let arcs: usize = m.iter().map(|m| m.arcs.len()).sum();
    let set = LibSet::from_libraries(
        "tt",
        vec![LoadedLib {
            path: "asap7".to_owned(),
            digest: [0; 32],
            library: Arc::new(lib.clone()),
        }],
    )
    .unwrap();
    let t = Instant::now();
    let (p, _) = PackedLib::build(&set).unwrap();
    let secs = t.elapsed().as_secs_f64();
    let notes = p.wave_notes().into_iter().map(|d| d.message).collect();
    (arcs, p.data.len() * 8, secs, notes)
}

#[test]
#[ignore = "measurement: needs SC_ASAP7 and SC_ASAP7_CCS and takes minutes"]
fn ccs_measure_asap7_rvt() {
    let Some(ccs_dir) = craft_testdata::asap7_ccs() else {
        eprintln!("skipped: SC_ASAP7_CCS is not set");
        return;
    };
    let nldm_dir = craft_testdata::asap7();
    // Two builds of each kit, alternating, for the build time.
    let mut times = [Vec::new(), Vec::new()];
    let mut last = None;
    for _ in 0..2 {
        let (n, tn) = kit("nldm", &nldm_dir);
        times[0].push(tn);
        let (c, tc) = kit("ccs", &ccs_dir);
        times[1].push(tc);
        last = Some((n, c));
    }
    let (n, c) = last.unwrap();
    eprintln!("build seconds nldm {:?} ccs {:?}", times[0], times[1]);
    for (name, b) in [("nldm", &n), ("ccs", &c)] {
        let (arcs, packed_bytes, secs, notes) = packed(&b.library);
        eprintln!(
            "{name}: .sclib {} bytes, arcs {arcs}, packed data {packed_bytes} bytes (pack {secs:.3} s)",
            b.bytes.len()
        );
        for n in notes {
            eprintln!("  note: {n}");
        }
    }
    let derate = c.library.thresholds.slew_derate;
    eprintln!("CCS against the tables of the same files, at the grid points:");
    compare(&c.library, thresholds(&c.library), derate);
}
