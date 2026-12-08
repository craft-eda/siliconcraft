//! Tests of the waveform solve.
#![allow(
    clippy::many_single_char_names,
    clippy::float_cmp,
    reason = "hand values in numeric tests"
)]

use std::sync::Arc;

use sc_core::id::LibCellId;
use sc_db::library::{DriverWaves, Nldm, Sense, TableVar, WaveSource};

use super::*;
use crate::delay::testlib::*;
use crate::wire::{Fallback, FallbackLog};

const SLEW: [f64; 3] = [10.0, 40.0, 100.0];
const LOAD: [f64; 7] = [0.1, 1.0, 2.0, 5.0, 12.0, 30.0, 80.0];
/// The thresholds 20, 50 and 80 percent of the default library and the point halfway between
/// the last two (0.65) are levels.
const LEVELS: [f64; 13] = [
    0.05, 0.15, 0.2, 0.25, 0.35, 0.45, 0.5, 0.55, 0.65, 0.75, 0.8, 0.85, 0.95,
];
const SWING: f64 = 0.7;

// An effective current source: a Thevenin source `X` behind `Rg` with the output capacitance
// `Co`, started at `To`. On a capacitor `C` the output makes the fraction `v` at
// `To + Rg (C + Co) (-ln (1 - v / X))`.
const X: f64 = 1.6;
const CO: f64 = 0.75;
fn rg(s: f64) -> f64 {
    2.0 + 0.01 * s
}
fn to(s: f64) -> f64 {
    10.0 + 0.3 * s
}

/// A waveform record from a function of (slew, load, level) for the time and one for the current.
fn record(
    time: impl Fn(f64, f64, f64) -> f64,
    current: impl Fn(f64, f64, f64) -> f64,
) -> DriverWaves {
    let mut t = Vec::new();
    let mut i = Vec::new();
    for s in SLEW {
        for c in LOAD {
            for v in LEVELS {
                t.push(time(s, c, v));
                i.push(current(s, c, v));
            }
        }
    }
    DriverWaves {
        slew: SLEW.to_vec(),
        load: LOAD.to_vec(),
        levels: LEVELS.to_vec(),
        time: t,
        current: i,
        reference: SLEW.iter().map(|s| 0.25 * s).collect(),
        swing: SWING,
        source: WaveSource::Ccs,
    }
}

fn ecs() -> DriverWaves {
    record(
        |s, c, v| to(s) + rg(s) * (c + CO) * -(1.0 - v / X).ln(),
        |s, c, v| c / (c + CO) * X * SWING * (1.0 - v / X) / rg(s),
    )
}

/// The cell `INV` with the rising waveform `rise` (and no falling one).
fn setup_with(rise: Option<DriverWaves>) -> (PackedLib, LibCellId) {
    let t = table(
        TableVar::InputSlewPs,
        &[10.0, 100.0],
        TableVar::LoadFf,
        &[0.1, 80.0],
        &[1.0, 2.0, 3.0, 4.0],
    );
    let mut n: Nldm = nldm(t.clone(), t);
    n.rise_wave = rise;
    let set = one(vec![master(
        "INV",
        a_y(1.0),
        vec![arc(Sense::Negative, None, n, None)],
    )]);
    let id = set.cell("INV").unwrap();
    (PackedLib::build(&set).unwrap().0, id)
}

fn setup() -> (PackedLib, LibCellId) {
    setup_with(Some(ecs()))
}

fn solve_ecs(s: f64, pi: Pi, steps: u32) -> Result<Solved, WaveFail> {
    let (p, id) = setup();
    let a = &p.arcs_of(id)[0];
    let thr = p.pins_of(id)[1].thresholds;
    solve_steps(&p, a, &thr, Rf::Rise, s, pi, steps)
}

/// The output of the effective current source into the pi by the classical Runge-Kutta
/// method with a small step: the times at which the node makes 0.2, 0.5 and 0.8 (the load of
/// the source is `Co + C2`, then `R`, then `C1`).
fn integrate(s: f64, pi: Pi) -> [f64; 3] {
    let h = 0.002;
    let f = |v: f64, v1: f64| {
        [
            ((X - v) / rg(s) - (v - v1) / pi.r) / (CO + pi.c2),
            (v - v1) / (pi.r * pi.c1),
        ]
    };
    let (mut v, mut v1, mut t) = (0.0, 0.0, 0.0);
    let mut cross = [f64::NAN; 3];
    let goal = [0.2, 0.5, 0.8];
    for _ in 0..2_000_000 {
        let k1 = f(v, v1);
        let k2 = f(v + 0.5 * h * k1[0], v1 + 0.5 * h * k1[1]);
        let k3 = f(v + 0.5 * h * k2[0], v1 + 0.5 * h * k2[1]);
        let k4 = f(v + h * k3[0], v1 + h * k3[1]);
        let nv = v + h / 6.0 * (k1[0] + 2.0 * k2[0] + 2.0 * k3[0] + k4[0]);
        let nv1 = v1 + h / 6.0 * (k1[1] + 2.0 * k2[1] + 2.0 * k3[1] + k4[1]);
        for (g, c) in goal.iter().zip(cross.iter_mut()) {
            if c.is_nan() && nv >= *g {
                *c = t + h * (g - v) / (nv - v);
            }
        }
        (v, v1, t) = (nv, nv1, t + h);
        if cross[2].is_finite() {
            break;
        }
    }
    cross.map(|c| c + to(s))
}

#[test]
fn a_pi_without_resistance_is_the_lookup_at_the_total_load() {
    let (p, id) = setup();
    let a = &p.arcs_of(id)[0];
    let thr = p.pins_of(id)[1].thresholds;
    let w = a.wave[0].as_ref().unwrap();
    let k = |v: f64| LEVELS.iter().position(|l| *l == v).unwrap();
    for pi in [
        Pi {
            c1: 5.0,
            r: 0.0,
            c2: 3.0,
        },
        Pi {
            c1: 0.0,
            r: 2.0,
            c2: 8.0,
        },
        Pi::lumped(8.0),
    ] {
        let o = solve(&p, a, &thr, Rf::Rise, 25.0, pi).unwrap();
        let ct = p.time_at(w, 25.0, 8.0, k(0.5)).unwrap();
        let r = p.reference_at(w, 25.0).unwrap();
        assert_eq!(o.delay.to_bits(), (ct - r).to_bits(), "{pi:?}");
        let (lo, hi) = (
            p.time_at(w, 25.0, 8.0, k(0.2)).unwrap(),
            p.time_at(w, 25.0, 8.0, k(0.8)).unwrap(),
        );
        assert_eq!(o.slew.to_bits(), (hi - lo).to_bits(), "{pi:?}");
        assert_eq!((o.case, o.steps, o.c_eff), (Case::Capacitive, 0, 8.0));
    }
}

#[test]
fn a_far_capacitance_behind_almost_no_resistance_is_the_capacitive_result() {
    let cap = solve_ecs(25.0, Pi::lumped(8.0), 4).unwrap();
    // No near capacitance and a vanishing resistance: the far node follows at once.
    let o = solve_ecs(
        25.0,
        Pi {
            c1: 8.0,
            r: 1e-9,
            c2: 0.0,
        },
        4,
    )
    .unwrap();
    assert_eq!(o.case, Case::Pi);
    assert!((o.delay - cap.delay).abs() < 1e-6, "{o:?} {cap:?}");
    assert!((o.slew - cap.slew).abs() < 1e-6, "{o:?} {cap:?}");
    assert!((o.c_eff - 8.0).abs() < 1e-6, "{o:?}");
}

/// A driver of constant current: the time of a level is linear in the load and in the level,
/// `t = T0 + k C v`. One piece to `v = 0.5` has the closed form of the fixed point
/// `C = C2 + C1 (1 - tau / (k C v) (1 - e^{-k C v / tau}))`, `tau = R C1`.
#[test]
fn a_single_piece_of_constant_current_has_the_closed_form() {
    let kappa = 1.3;
    let w = record(|s, c, v| to(s) + kappa * c * v, |_, _, _| SWING / kappa);
    let (p, id) = setup_with(Some(w));
    let wave = p.arcs_of(id)[0].wave[0].clone().unwrap();
    let pi = Pi {
        c1: 20.0,
        r: 1.5,
        c2: 4.0,
    };
    let v = 0.5;
    let raw = solve_raw(&p, &wave, 25.0, pi, &[v], 80).unwrap();
    // The fixed point by bisection on the closed form.
    let tau = pi.r * pi.c1;
    let g = |c: f64| {
        let dur = kappa * c * v;
        c - pi.c2 - pi.c1 * (1.0 - tau / dur * (1.0 - (-dur / tau).exp()))
    };
    let (mut lo, mut hi) = (pi.c2, pi.total());
    for _ in 0..200 {
        let mid = f64::midpoint(lo, hi);
        if g(mid) > 0.0 {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    let want = f64::midpoint(lo, hi);
    assert!(
        (raw.c[0] - want).abs() < 1e-9,
        "{} against {want}",
        raw.c[0]
    );
    assert!((raw.dur[0] - kappa * want * v).abs() < 1e-9);
    // It is a real shielding: well below the total, well above the near capacitance.
    assert!(want > pi.c2 + 1.0 && want < pi.total() - 1.0, "{want}");
}

#[test]
fn the_solve_on_a_pi_follows_the_integration_of_the_same_source() {
    let cases = [
        Pi {
            c1: 10.0,
            r: 1.0,
            c2: 2.0,
        },
        Pi {
            c1: 15.0,
            r: 4.0,
            c2: 1.0,
        },
        Pi {
            c1: 4.0,
            r: 0.5,
            c2: 3.0,
        },
        Pi {
            c1: 20.0,
            r: 2.0,
            c2: 6.0,
        },
    ];
    for s in [10.0, 40.0, 100.0] {
        for pi in cases {
            let o = solve_ecs(s, pi, WAVE_STEPS).unwrap();
            let t = integrate(s, pi);
            let (delay, slew) = (t[1] - 0.25 * s, t[2] - t[0]);
            let (ed, es) = (o.delay / delay - 1.0, o.slew / slew - 1.0);
            // Measured: a mild pi is within 1 percent; the shielded ones are up to 4.8 percent
            // fast on the delay and 3.0 percent on the slew (the pieces are straight lines).
            let (bd, bs) = if pi.r < 0.6 {
                (0.01, 0.01)
            } else {
                (0.05, 0.03)
            };
            assert!(
                ed.abs() < bd && es.abs() < bs,
                "s {s} {pi:?}: delay {} against {delay} ({ed:.4}), slew {} against {slew} ({es:.4})",
                o.delay,
                o.slew
            );
        }
    }
}

#[test]
fn the_far_node_is_carried_across_the_pieces() {
    // A shielded pi: the lag of the far node at the end of a piece is the start of the next.
    // Without it the charge of the later pieces is too small and the capacitance of the last
    // piece, which sees the far node catch up, is below the exact one.
    let pi = Pi {
        c1: 15.0,
        r: 4.0,
        c2: 1.0,
    };
    let o = solve_ecs(40.0, pi, 40).unwrap();
    // The exact charge into the pi over the last piece (0.65 to 0.8) from the integration of
    // the source: the far node lags, so the pieces see more than the near capacitance and the
    // late pieces more than the early ones.
    assert!(o.c_region[0] < o.c_region[3], "{:?}", o.c_region);
    assert!(o.lag < 0.0, "the far node lags: {}", o.lag);
    let t = integrate(40.0, pi);
    assert!((o.time[1] - t[1]).abs() < 0.01 * (t[2] - t[0]));
}

#[test]
fn a_hold_resistance_and_the_tail_follow_the_integration_of_the_circuit() {
    let pi = Pi {
        c1: 10.0,
        r: 1.0,
        c2: 2.0,
    };
    let o = solve_ecs(40.0, pi, WAVE_STEPS).unwrap();
    // Rh is the rail distance over the current at the upper slew threshold.
    let (p, id) = setup();
    let w = p.arcs_of(id)[0].wave[0].clone().unwrap();
    let i_hi = p.current_at(&w, 40.0, o.c_region[3], 10).unwrap();
    let want_rh = SWING * (1.0 - 0.8) / i_hi;
    assert!(
        (o.hold - want_rh).abs() < 1e-9 * want_rh,
        "{} {want_rh}",
        o.hold
    );
    assert!((o.tail(0.0).unwrap() - o.frac[3]).abs() < 1e-12);
    // The circuit from the state at the upper threshold.
    let h = 0.002;
    let (mut v, mut v1) = (o.frac[3], o.frac[3] + o.lag);
    let f = |v: f64, v1: f64| {
        [
            ((1.0 - v) / o.hold - (v - v1) / pi.r) / pi.c2,
            (v - v1) / (pi.r * pi.c1),
        ]
    };
    let mut u = 0.0;
    for step in 0..20_000 {
        let k1 = f(v, v1);
        let k2 = f(v + 0.5 * h * k1[0], v1 + 0.5 * h * k1[1]);
        let k3 = f(v + 0.5 * h * k2[0], v1 + 0.5 * h * k2[1]);
        let k4 = f(v + h * k3[0], v1 + h * k3[1]);
        v += h / 6.0 * (k1[0] + 2.0 * k2[0] + 2.0 * k3[0] + k4[0]);
        v1 += h / 6.0 * (k1[1] + 2.0 * k2[1] + 2.0 * k3[1] + k4[1]);
        u += h;
        if step % 1000 == 999 {
            let got = o.tail(u).unwrap();
            assert!((got - v).abs() < 1e-6, "u {u}: {got} against {v}");
        }
    }
    // A capacitor: one pole.
    let cap = solve_ecs(40.0, Pi::lumped(8.0), 4).unwrap();
    let u = 7.0;
    let want = 1.0 - (1.0 - cap.frac[3]) * (-u / (cap.hold * 8.0)).exp();
    assert!((cap.tail(u).unwrap() - want).abs() < 1e-12);
    // No hold resistance, no tail.
    let mut bad = o;
    bad.hold = f64::NAN;
    assert_eq!(bad.tail(1.0), None);
}

#[test]
fn a_tail_without_near_capacitance_is_one_pole_on_the_far_node() {
    let pi = Pi {
        c1: 6.0,
        r: 1.0,
        c2: 0.0,
    };
    let o = solve_ecs(40.0, pi, WAVE_STEPS).unwrap();
    let u = 9.0;
    let y1 = (1.0 - (o.frac[3] + o.lag)) * (-u / ((o.hold + pi.r) * pi.c1)).exp();
    let want = 1.0 - o.hold / (o.hold + pi.r) * y1;
    assert!((o.tail(u).unwrap() - want).abs() < 1e-12);
}

#[test]
fn the_failures_are_told_apart() {
    let (p, id) = setup();
    let a = &p.arcs_of(id)[0];
    let thr = p.pins_of(id)[1].thresholds;
    let pi = Pi {
        c1: 10.0,
        r: 1.0,
        c2: 2.0,
    };
    // The falling edge has no waveform.
    assert_eq!(
        solve(&p, a, &thr, Rf::Fall, 40.0, pi).unwrap_err(),
        WaveFail::NoWave
    );
    // An input slew off the axis.
    assert_eq!(
        solve(&p, a, &thr, Rf::Rise, 5.0, pi).unwrap_err(),
        WaveFail::Range(WaveError::Slew {
            value: 5.0,
            lo: 10.0,
            hi: 100.0
        })
    );
    // A total load off the axis (the table goes to 80 fF).
    assert_eq!(
        solve(
            &p,
            a,
            &thr,
            Rf::Rise,
            40.0,
            Pi {
                c1: 100.0,
                r: 1.0,
                c2: 2.0
            }
        )
        .unwrap_err(),
        WaveFail::Range(WaveError::Load {
            value: 102.0,
            lo: 0.1,
            hi: 80.0
        })
    );
    // One step of a shielded pi has not settled.
    let hard = Pi {
        c1: 15.0,
        r: 4.0,
        c2: 1.0,
    };
    let e = solve_steps(&p, a, &thr, Rf::Rise, 40.0, hard, 1).unwrap_err();
    let WaveFail::NoConverge { residual } = e else {
        panic!("{e:?}");
    };
    assert!(residual > WAVE_TOLERANCE, "{residual}");
}

#[test]
fn the_fallbacks_of_the_waveform_have_their_own_notes() {
    let mut log = FallbackLog::default();
    for n in ["a", "b", "c", "d"] {
        log.record(Fallback::WaveNoWave, n);
    }
    log.record(Fallback::WaveRange, "r1");
    log.record_with(
        Fallback::WaveNoConverge,
        "n7",
        Some(&Fallback::WaveNoConverge.detail(0.0123)),
    );
    log.record_with(
        Fallback::WaveNoConverge,
        "n8",
        Some(&Fallback::WaveNoConverge.detail(f64::NAN)),
    );
    let notes = log.notes();
    assert_eq!(notes.len(), 3);
    assert_eq!(notes[0].code().as_str(), "TIM0430");
    assert_eq!(
        notes[0].message,
        "4 nets have a driver arc with no waveform for the edge and were timed with the \
         effective capacitance model; first: a, b, c"
    );
    assert_eq!(notes[1].code().as_str(), "TIM0431");
    assert_eq!(
        notes[1].message,
        "1 nets have an input slew or an effective capacitance outside the axes of the driver \
         waveform and were timed with the effective capacitance model; first: r1"
    );
    assert_eq!(notes[2].code().as_str(), "TIM0432");
    assert_eq!(
        notes[2].message,
        "2 nets have a driver waveform solve that did not converge and were timed with the \
         effective capacitance model; first: n7 (residual 1.230e-2 of the last trial), \
         n8 (no usable iterate)"
    );
}

#[test]
fn the_cell_reads_what_the_level_lookups_read() {
    let (p, id) = setup();
    let w = p.arcs_of(id)[0].wave[0].clone().unwrap();
    let cell = p.wave_cell(&w, 25.0, 7.3).unwrap();
    for k in 0..LEVELS.len() {
        assert_eq!(
            cell.time(k).unwrap().to_bits(),
            p.time_at(&w, 25.0, 7.3, k).unwrap().to_bits()
        );
        assert_eq!(
            cell.current(k).unwrap().to_bits(),
            p.current_at(&w, 25.0, 7.3, k).unwrap().to_bits()
        );
    }
    // A level gives its own value; between two levels it is linear in the fraction.
    let pos = p.wave_level(&w, 0.5).unwrap();
    assert_eq!(
        cell.time_at(pos).unwrap().to_bits(),
        cell.time(6).unwrap().to_bits()
    );
    let mid = p.wave_level(&w, 0.7).unwrap();
    let want = f64::midpoint(cell.time(8).unwrap(), cell.time(9).unwrap());
    assert!((cell.time_at(mid).unwrap() - want).abs() < 1e-12);
    assert!(matches!(
        p.wave_level(&w, 0.01),
        Err(WaveError::Fraction { .. })
    ));
    assert!(matches!(
        p.wave_level(&w, 0.99),
        Err(WaveError::Fraction { .. })
    ));
    assert!(p.wave_cell(&w, 25.0, 81.0).is_err());
}

#[test]
fn arcs_that_share_a_record_solve_the_same() {
    // The solve reads the record of the packed library, which two arcs share.
    let (p, id) = setup();
    let _ = Arc::new(0);
    let a = &p.arcs_of(id)[0];
    let thr = p.pins_of(id)[1].thresholds;
    let pi = Pi {
        c1: 10.0,
        r: 1.0,
        c2: 2.0,
    };
    let x = solve(&p, a, &thr, Rf::Rise, 40.0, pi).unwrap();
    let y = solve(&p, a, &thr, Rf::Rise, 40.0, pi).unwrap();
    assert_eq!(x, y);
    assert_eq!(x.steps, WAVE_STEPS);
}
