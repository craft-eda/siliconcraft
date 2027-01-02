//! The sink waveform of the waveform model against the sink rule of the effective capacitance
//! model, on the CCS waveforms of the ASAP7 RVT kit (needs `SC_ASAP7` and `SC_ASAP7_CCS`; both
//! from `nix develop`). Ignored: it prints the numbers of the design page "Delay calculation".
//!
//! `nix develop -c cargo nextest run -p sc-timing --run-ignored only wave_sink_measure -j1 --no-capture`
#![allow(
    clippy::unwrap_used,
    clippy::print_stderr,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::many_single_char_names,
    clippy::disallowed_methods,
    reason = "measurement code"
)]

use std::collections::BTreeMap;
use std::sync::Arc;

use craft_core::id::LibCellId;
use craft_db::{LibSet, LoadedLib};
use sc_timing::Rf;
use sc_timing::delay::{DelayMode, PackedLib, calc};
use sc_timing::wire::ceff::{arc_resistance, ceff};
use sc_timing::wire::pi::Pi;
use sc_timing::wire::shape::Shape;
use sc_timing::wire::shape_cache::arc_shape;
use sc_timing::wire::sink::{Drive, sink_ceff};
use sc_timing::wire::wave::{hold_resistance, solve};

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

/// The packed ASAP7 RVT library with the CCS waveforms, `None` without `SC_ASAP7_CCS`.
fn ccs_lib() -> Option<PackedLib> {
    let ccs_dir = craft_testdata::asap7_ccs()?;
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
    Some(PackedLib::build(&set).unwrap().0)
}

#[test]
#[ignore = "measurement: needs SC_ASAP7 and SC_ASAP7_CCS"]
fn wave_sink_measure_asap7_ccs() {
    let Some(lib) = ccs_lib() else {
        eprintln!("skipped: SC_ASAP7_CCS is not set");
        return;
    };
    let correlate = calc(DelayMode::Correlate);
    // Per kind of pi (the far node's R C1 of 2, 10 and 40 ps; a third of the load near) and
    // sink (Elmore delay of the sink: R C1 and 2 R C1): the differences of the waveform model
    // to the effective capacitance model, in percent of the latter, and in ps for the wire delay.
    let mut rows: BTreeMap<String, [Vec<f64>; 4]> = BTreeMap::new();
    let mut counts: BTreeMap<String, [u64; 2]> = BTreeMap::new();
    for ci in 0..lib.cells.len() {
        let id = LibCellId::new(u32::try_from(ci).unwrap());
        for arc in lib.arcs_of(id) {
            let thr = lib.pins_of(id)[usize::from(arc.to_pin)].thresholds;
            for out in Rf::ALL {
                let Some(w) = &arc.wave[out.idx()] else {
                    continue;
                };
                let (slews, loads) = (lib.wave_slews(w).to_vec(), lib.wave_loads(w).to_vec());
                let s = slews[slews.len() / 2];
                let ctot = loads[loads.len() / 2];
                for (kind, tau) in [("tau2", 2.0), ("tau10", 10.0), ("tau40", 40.0)] {
                    let (c1, c2) = (ctot * 2.0 / 3.0, ctot / 3.0);
                    let pi = Pi {
                        c1,
                        r: tau / c1,
                        c2,
                    };
                    let Some(d) = ceff(&lib, arc, &thr, out, s, pi, correlate, 8) else {
                        continue;
                    };
                    let Some(rd) = arc_resistance(&lib, arc, &thr, out, s, pi.total(), correlate)
                    else {
                        continue;
                    };
                    let shape = solve(&lib, arc, &thr, out, s, pi).ok().and_then(|o| {
                        let hold = hold_resistance(&lib, arc, out, s, &o)?;
                        Some((o.slew, Shape::of(&o, hold)?))
                    });
                    for (name, elmore) in [("1x", tau), ("2x", 2.0 * tau)] {
                        let key = format!("{kind} sink {name}");
                        let n = counts.entry(key.clone()).or_default();
                        let Some((wave_slew, shape)) = shape else {
                            n[1] += 1;
                            continue;
                        };
                        n[0] += 1;
                        let dmp = sink_ceff(
                            elmore,
                            d.drv_slew,
                            || {
                                Ok(Drive {
                                    rd,
                                    pi,
                                    shape: None,
                                })
                            },
                            &thr,
                            &thr,
                            out,
                        );
                        let wav = sink_ceff(
                            elmore,
                            wave_slew,
                            || {
                                Ok(Drive {
                                    rd: 0.0,
                                    pi,
                                    shape: Some(shape),
                                })
                            },
                            &thr,
                            &thr,
                            out,
                        );
                        let v = rows.entry(key).or_default();
                        v[0].push(wav.delay - dmp.delay);
                        v[1].push(100.0 * (wav.slew / dmp.slew - 1.0));
                        v[2].push(wav.slew - wave_slew - (dmp.slew - d.drv_slew));
                        v[3].push(100.0 * (wav.delay / dmp.delay - 1.0));
                    }
                }
            }
        }
    }
    cost(&lib);
    for (key, mut v) in rows {
        eprintln!(
            "  {key}: ok {} no shape {}",
            counts[&key][0], counts[&key][1]
        );
        let [a, b, c, d] = &mut v;
        line("wire delay difference, ps", a);
        line("sink slew, rel %", b);
        line("slew growth difference, ps", c);
        line("wire delay, rel %", d);
    }
}

/// The cost of a net of `SINKS` sinks on one thread, back to back: the effective capacitance
/// model (one `ceff`, then for each sink `arc_resistance` and `sink_ceff`) against the waveform
/// model (one `solve` for the driver, then for each sink `arc_shape`, which solves once for the net
/// and keeps the result, and `sink_ceff` with the shape), per arc edge at the middle of the grid on a
/// pi of R C1 = 10 ps, the sum over all arcs divided by their number.
fn cost(lib: &PackedLib) {
    const SINKS: usize = 50;
    let correlate = calc(DelayMode::Correlate);
    let mut jobs = Vec::new();
    for ci in 0..lib.cells.len() {
        let id = LibCellId::new(u32::try_from(ci).unwrap());
        for arc in lib.arcs_of(id) {
            let thr = lib.pins_of(id)[usize::from(arc.to_pin)].thresholds;
            for out in Rf::ALL {
                let Some(w) = &arc.wave[out.idx()] else {
                    continue;
                };
                let (slews, loads) = (lib.wave_slews(w), lib.wave_loads(w));
                let s = slews[slews.len() / 2];
                let ctot = loads[loads.len() / 2];
                let (c1, c2) = (ctot * 2.0 / 3.0, ctot / 3.0);
                let pi = Pi {
                    c1,
                    r: 10.0 / c1,
                    c2,
                };
                jobs.push((arc, thr, out, s, pi));
            }
        }
    }
    let mut sink = 0.0;
    for rep in 0..2 {
        let t = std::time::Instant::now();
        for (arc, thr, out, s, pi) in &jobs {
            let d = ceff(lib, arc, thr, *out, *s, *pi, correlate, 8).unwrap();
            for k in 0..SINKS {
                let rd = arc_resistance(lib, arc, thr, *out, *s, pi.total(), correlate).unwrap();
                let o = sink_ceff(
                    5.0 + k as f64,
                    d.drv_slew,
                    || {
                        Ok(Drive {
                            rd,
                            pi: *pi,
                            shape: None,
                        })
                    },
                    thr,
                    thr,
                    *out,
                );
                sink += o.delay;
            }
        }
        let ceff_ns = t.elapsed().as_secs_f64() * 1e9 / jobs.len() as f64;
        let t = std::time::Instant::now();
        let mut ok = 0_u32;
        for (arc, thr, out, s, pi) in &jobs {
            let Ok(o) = solve(lib, arc, thr, *out, *s, *pi) else {
                continue;
            };
            ok += 1;
            for k in 0..SINKS {
                let Some((_, shape)) = arc_shape(lib, arc, thr, *out, *s, *pi) else {
                    continue;
                };
                let w = sink_ceff(
                    5.0 + k as f64,
                    o.slew,
                    || {
                        Ok(Drive {
                            rd: 0.0,
                            pi: *pi,
                            shape: Some(shape),
                        })
                    },
                    thr,
                    thr,
                    *out,
                );
                sink += w.delay;
            }
        }
        let wave_ns = t.elapsed().as_secs_f64() * 1e9 / jobs.len() as f64;
        if rep == 1 {
            eprintln!(
                "cost per arc edge of a net of {SINKS} sinks (one thread): ceff {ceff_ns:.0} ns, waveform {wave_ns:.0} ns ({ok} of {} solved) {sink:.1}",
                jobs.len()
            );
        }
    }
}
