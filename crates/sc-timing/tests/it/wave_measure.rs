//! The waveform solve on the CCS waveforms of the ASAP7 RVT kit (needs `SC_ASAP7` and
//! `SC_ASAP7_CCS`; both from `nix develop`). Ignored: it prints the numbers of the design page
//! "Delay calculation" (the slew read, and the solve against the effective capacitance model).
//!
//! `nix develop -c cargo nextest run -p sc-timing --run-ignored only wave_measure -j1 --no-capture`
#![allow(
    clippy::unwrap_used,
    clippy::print_stderr,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::many_single_char_names,
    clippy::type_complexity,
    reason = "measurement code"
)]

use std::collections::BTreeMap;
use std::sync::Arc;

use sc_core::id::LibCellId;
use sc_db::{LibSet, LoadedLib};
use sc_timing::Rf;
use sc_timing::delay::{DelayMode, PackedLib, calc};
use sc_timing::wire::ceff::ceff;
use sc_timing::wire::pi::Pi;
use sc_timing::wire::wave::{HI, LO, Solved, TH, WaveFail, solve};

use super::ccs_measure::kit;

fn pct(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return f64::NAN;
    }
    sorted[((sorted.len() - 1) as f64 * p).round() as usize]
}

fn line(name: &str, v: &mut [f64]) {
    v.sort_by(f64::total_cmp);
    let mean = v.iter().sum::<f64>() / v.len().max(1) as f64;
    eprintln!(
        "    {name:34} n {:6} mean {mean:+8.3} p5 {:+8.3} p50 {:+8.3} p95 {:+8.3}",
        v.len(),
        pct(v, 0.05),
        pct(v, 0.5),
        pct(v, 0.95)
    );
}

/// The slew read from the 50 to 90 percent span (the levels that the CCS data holds well),
/// scaled to the span between the slew thresholds.
fn upper_read(s: &Solved, derate: f64) -> f64 {
    (s.time[HI] - s.time[TH]) / (s.frac[HI] - s.frac[TH]) * (s.frac[HI] - s.frac[LO]) / derate
}

#[test]
#[ignore = "measurement: needs SC_ASAP7 and SC_ASAP7_CCS"]
fn wave_measure_asap7_ccs() {
    let Some(ccs_dir) = sc_testdata::asap7_ccs() else {
        eprintln!("skipped: SC_ASAP7_CCS is not set");
        return;
    };
    let (c, _) = kit("ccs", &ccs_dir);
    let set = LibSet::from_libraries(
        "tt",
        vec![LoadedLib {
            path: "asap7".to_owned(),
            digest: [0; 32],
            library: Arc::new(c.library.clone()),
        }],
    )
    .unwrap();
    let (lib, _) = PackedLib::build(&set).unwrap();
    let correlate = calc(DelayMode::Correlate);

    // The slew read at the grid points on a capacitor (the wave is read at the load): both
    // reads against the slew table of the same file, by input slew and load index.
    let mut all: [Vec<f64>; 2] = Default::default();
    let mut slow_small: [Vec<f64>; 2] = Default::default();
    let mut rest: [Vec<f64>; 2] = Default::default();
    let mut delay_all: Vec<f64> = Vec::new();
    // The solve on pi loads against the effective capacitance model, per kind of pi.
    let mut diff: BTreeMap<&str, [Vec<f64>; 4]> = BTreeMap::new();
    let mut outcome: BTreeMap<&str, [u64; 4]> = BTreeMap::new();
    let mut edges = 0usize;
    for ci in 0..lib.cells.len() {
        let id = LibCellId::new(u32::try_from(ci).unwrap());
        for arc in lib.arcs_of(id) {
            let thr = lib.pins_of(id)[usize::from(arc.to_pin)].thresholds;
            for out in Rf::ALL {
                let Some(w) = &arc.wave[out.idx()] else {
                    continue;
                };
                let (slews, loads) = (lib.wave_slews(w).to_vec(), lib.wave_loads(w).to_vec());
                edges += 1;
                for (si, &s) in slews.iter().enumerate() {
                    for (li, &l) in loads.iter().enumerate() {
                        let Ok(o) = solve(&lib, arc, &thr, out, s, Pi::lumped(l)) else {
                            continue;
                        };
                        let Some(t) = correlate.arc(&lib, arc, s, l, out) else {
                            continue;
                        };
                        if t.slew <= 0.0 || t.delay <= 0.0 {
                            continue;
                        }
                        let e = [
                            100.0 * (o.slew / t.slew - 1.0),
                            100.0 * (upper_read(&o, thr.derate) / t.slew - 1.0),
                        ];
                        delay_all.push(100.0 * (o.delay / t.delay - 1.0));
                        let slow_small_pt = si >= slews.len() - 3 && li < 3;
                        for k in 0..2 {
                            all[k].push(e[k]);
                            if slow_small_pt {
                                slow_small[k].push(e[k]);
                            } else {
                                rest[k].push(e[k]);
                            }
                        }
                    }
                }
                // Pi loads at the middle of the grid: a third of the load near, two thirds
                // far, with the far node's time constant R C1 of 2, 10 and 40 ps.
                let s = slews[slews.len() / 2];
                let ctot = loads[loads.len() / 2];
                for (kind, tau) in [("tau2", 2.0), ("tau10", 10.0), ("tau40", 40.0)] {
                    let (c1, c2) = (ctot * 2.0 / 3.0, ctot / 3.0);
                    let pi = Pi {
                        c1,
                        r: tau / c1,
                        c2,
                    };
                    let d = ceff(&lib, arc, &thr, out, s, pi, correlate, 8).unwrap();
                    let o = outcome.entry(kind).or_default();
                    match solve(&lib, arc, &thr, out, s, pi) {
                        Ok(r) => {
                            o[0] += 1;
                            let v = diff.entry(kind).or_default();
                            v[0].push(100.0 * (r.delay / d.drv_delay - 1.0));
                            v[1].push(100.0 * (r.slew / d.drv_slew - 1.0));
                            v[2].push(100.0 * (upper_read(&r, thr.derate) / d.drv_slew - 1.0));
                            v[3].push(r.c_eff / d.c_eff - 1.0);
                        }
                        Err(WaveFail::NoWave | WaveFail::Thresholds | WaveFail::Range(_)) => {
                            o[1] += 1;
                        }
                        Err(WaveFail::NoConverge { .. }) => o[3] += 1,
                    }
                }
            }
        }
    }
    report(
        edges,
        [&mut all, &mut slow_small, &mut rest],
        &mut delay_all,
        diff,
        &outcome,
    );
}

type Errors = [Vec<f64>; 2];

fn report(
    edges: usize,
    sets: [&mut Errors; 3],
    delay_all: &mut [f64],
    diff: BTreeMap<&str, [Vec<f64>; 4]>,
    outcome: &BTreeMap<&str, [u64; 4]>,
) {
    eprintln!("arc edges with a CCS wave: {edges}");
    eprintln!("slew read on a capacitor against the slew table of the same file (rel %):");
    for (name, v) in ["all points", "slow slew and small load", "the rest"]
        .into_iter()
        .zip(sets)
    {
        line("thresholds (lo to hi)", &mut v[0]);
        line("50 to 90 percent scaled", &mut v[1]);
        eprintln!("      ^ {name}");
    }
    line("delay at the output threshold", delay_all);
    eprintln!("solve on pi loads against the effective capacitance model (rel %):");
    for (kind, mut v) in diff {
        eprintln!(
            "  {kind}: ok {} out of range {} not converged {}",
            outcome[kind][0], outcome[kind][1], outcome[kind][3]
        );
        let [a, b, c, d] = &mut v;
        line("delay", a);
        line("slew, thresholds read", b);
        line("slew, 50 to 90 read", c);
        line("c_eff ratio - 1", d);
    }
}
