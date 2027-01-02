//! The residual of the waveform solve on the sky130 cells, and what the extension of an unsettled
//! solve costs (needs `SC_SKY130_HD`). Ignored: it prints the numbers of the design page "Delay
//! calculation".
//!
//! `nix develop -c cargo nextest run -p sc-timing --run-ignored only wave_residual -j1 --no-capture`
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

use std::sync::Arc;
use std::time::{Duration, Instant};

use craft_core::id::LibCellId;
use craft_db::{LibSet, LoadedLib};
use sc_libbuild::{LibInputs, SourceFile, build};
use sc_timing::Rf;
use sc_timing::delay::PackedLib;
use sc_timing::wire::pi::Pi;
use sc_timing::wire::wave::{
    CUM_ROUNDS, Limits, WAVE_MAX_STEPS, WAVE_STEPS, WaveFail, solve, solve_with,
};

fn file(path: &std::path::Path) -> SourceFile {
    SourceFile {
        bytes: std::fs::read(path).unwrap(),
        path: path.display().to_string(),
    }
}

fn lib() -> PackedLib {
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
    let built = build(&inputs, "test").unwrap();
    let set = LibSet::from_libraries(
        "tt",
        vec![LoadedLib {
            path: "sky130".to_owned(),
            digest: [0; 32],
            library: Arc::new(built.library),
        }],
    )
    .unwrap();
    PackedLib::build(&set).unwrap().0
}

fn pct(v: &[f64], p: f64) -> f64 {
    let mut v: Vec<f64> = v.iter().map(|x| x.abs()).collect();
    v.sort_by(f64::total_cmp);
    if v.is_empty() {
        return f64::NAN;
    }
    v[((v.len() - 1) as f64 * p).round() as usize]
}

/// What the grid found.
#[derive(Default)]
struct Tally {
    total: u64,
    plain_fail: u64,
    ext_fail: u64,
    ref_fail: u64,
    no_converge: u64,
    steps: Vec<u64>,
    /// Rounds used: up to 50, 51 to 75, 76 to 100.
    rounds: [u64; 3],
    t_plain: Duration,
    t_ext: Duration,
    dd: Vec<f64>,
    ds: Vec<f64>,
    still: Vec<String>,
}

/// One pi: the plain solve (the trials and rounds of the first version), the solve of the timer and
/// the reference.
fn one(t: &mut Tally, lib: &PackedLib, at: (usize, usize, Rf), s: f64, pi: Pi, reference: Limits) {
    let plain = Limits {
        steps: WAVE_STEPS,
        max_steps: WAVE_STEPS,
        rounds: 50,
    };
    let id = LibCellId::new(u32::try_from(at.0).unwrap());
    let arc = &lib.arcs_of(id)[at.1];
    let thr = lib.pins_of(id)[usize::from(arc.to_pin)].thresholds;
    let out = at.2;
    let t0 = Instant::now();
    let p = solve_with(lib, arc, &thr, out, s, pi, plain);
    t.t_plain += t0.elapsed();
    let t0 = Instant::now();
    let e = solve(lib, arc, &thr, out, s, pi);
    t.t_ext += t0.elapsed();
    if matches!(
        p,
        Err(WaveFail::Range(_)
            | WaveFail::Extrapolation(_)
            | WaveFail::SlewExtrapolation(_)
            | WaveFail::NoWave
            | WaveFail::Thresholds)
    ) {
        return;
    }
    t.total += 1;
    if let (Ok(a), Ok(b)) = (&p, &e) {
        assert_eq!(a, b, "a solve that settles keeps its bits");
    }
    if p.is_err() {
        t.plain_fail += 1;
    }
    match &e {
        Ok(b) => {
            t.steps[b.steps as usize] += 1;
            t.rounds[match b.cum_rounds {
                0..=50 => 0,
                51..=75 => 1,
                _ => 2,
            }] += 1;
        }
        Err(f) => {
            t.ext_fail += 1;
            if matches!(f, WaveFail::NoConverge { .. }) {
                t.no_converge += 1;
            }
            t.still
                .push(format!("cell {} {out:?} slew {s} {pi:?}: {f:?}", at.0));
        }
    }
    if p.is_err()
        && let Ok(o) = &e
    {
        match solve_with(lib, arc, &thr, out, s, pi, reference) {
            Ok(r) => {
                t.dd.push(100.0 * (o.anchored_delay() / r.anchored_delay() - 1.0));
                t.ds.push(100.0 * (o.anchored_slew() / r.anchored_slew() - 1.0));
            }
            Err(_) => t.ref_fail += 1,
        }
    }
}

/// Pis of the loads of a fanout tree: a total load from the axis to its end, a near share, and a
/// far time constant from 1 ps to 800 ps, on every arc with a waveform.
fn grid(lib: &PackedLib) -> Tally {
    let reference = Limits {
        steps: 60,
        max_steps: 60,
        rounds: 500,
    };
    let mut t = Tally {
        steps: vec![0; WAVE_MAX_STEPS as usize + 1],
        ..Tally::default()
    };
    for ci in 0..lib.cells.len() {
        let id = LibCellId::new(u32::try_from(ci).unwrap());
        for (ai, arc) in lib.arcs_of(id).iter().enumerate() {
            for out in Rf::ALL {
                let Some(w) = &arc.wave[out.idx()] else {
                    continue;
                };
                let slews = lib.wave_slews(w).to_vec();
                let loads = lib.wave_loads(w).to_vec();
                for &s in &[slews[1], slews[slews.len() / 2], slews[slews.len() - 2]] {
                    for &ctot in &[loads[1], loads[loads.len() / 2], loads[loads.len() - 1]] {
                        for &share in &[0.05, 0.2, 0.5, 0.9] {
                            for &tau in &[1.0, 5.0, 20.0, 50.0, 100.0, 200.0, 400.0, 800.0] {
                                let c2 = ctot * share;
                                let c1 = ctot - c2;
                                let pi = Pi {
                                    c1,
                                    r: tau / c1,
                                    c2,
                                };
                                one(&mut t, lib, (ci, ai, out), s, pi, reference);
                            }
                        }
                    }
                }
            }
        }
    }
    t
}

/// Prints how many solves need the extension of the trials and of the rounds, how many still do
/// not settle, how far the extended result is from the reference, and what the extension costs.
#[test]
#[ignore = "measurement: needs SC_SKY130_HD"]
fn wave_residual_sky130() {
    let t = grid(&lib());
    eprintln!(
        "solves {}; plain ({WAVE_STEPS} trials, 50 rounds) fails {}; extended ({WAVE_MAX_STEPS} trials, {CUM_ROUNDS} rounds) fails {}",
        t.total, t.plain_fail, t.ext_fail
    );
    eprintln!("trials used by the extended solves: {:?}", t.steps);
    eprintln!(
        "rounds used (up to 50, 51 to 75, 76 to 100): {:?}",
        t.rounds
    );
    eprintln!(
        "extended after a plain failure: n {}, reference did not settle {}; delay error p50 {:.3} p95 {:.3} max {:.3} %; slew error p50 {:.3} p95 {:.3} max {:.3} %",
        t.dd.len(),
        t.ref_fail,
        pct(&t.dd, 0.5),
        pct(&t.dd, 0.95),
        pct(&t.dd, 1.0),
        pct(&t.ds, 0.5),
        pct(&t.ds, 0.95),
        pct(&t.ds, 1.0),
    );
    eprintln!(
        "time plain {:?}, extended {:?} over {} solves",
        t.t_plain, t.t_ext, t.total
    );
    for what in t.still.iter().take(10) {
        eprintln!("still unsettled: {what}");
    }
}

/// A solve that does not settle in the trials and rounds of the first version settles with the
/// extension and is the result of a solve with 60 trials and 500 rounds (which settles as well);
/// a solve that settles has the same bits with and without it (asserted for every solve of the
/// grid). Needs both extensions to be used.
#[test]
fn an_unsettled_solve_is_extended_and_matches_the_reference() {
    let t = grid(&lib());
    assert!(t.plain_fail > 1000, "{}", t.plain_fail);
    assert_eq!(t.no_converge, 0);
    assert_eq!(t.ref_fail, 0);
    assert!(t.steps[WAVE_STEPS as usize + 1..].iter().sum::<u64>() > 1000);
    assert!(t.rounds[1] + t.rounds[2] > 0, "{:?}", t.rounds);
    assert!(pct(&t.dd, 1.0) < 1.0 && pct(&t.ds, 1.0) < 1.0);
}
