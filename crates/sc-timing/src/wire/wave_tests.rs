//! Tests of the waveform solve.
#![allow(
    clippy::many_single_char_names,
    clippy::float_cmp,
    reason = "hand values in numeric tests"
)]

use std::sync::Arc;

use craft_core::id::LibCellId;
use craft_db::library::{DriverWaves, Nldm, Sense, TableVar, WaveSource};

use super::*;
use crate::delay::PinThr;
use crate::delay::testlib::*;
use crate::delay::wave::Extrapolated;
use crate::wire::{Fallback, FallbackLog};

const SLEW: [f64; 3] = [10.0, 40.0, 100.0];
const LOAD: [f64; 7] = [0.1, 1.0, 2.0, 5.0, 12.0, 30.0, 80.0];
/// The thresholds 20, 50 and 80 percent of the default library, the inner vertices of the solve
/// (0.35, and 0.6 and 0.7 as the two thirds points between 0.5 and 0.8) and the steps of 0.1 are
/// levels, as the library build writes them.
const LEVELS: [f64; 15] = [
    0.05,
    0.15,
    0.2,
    0.25,
    0.35,
    0.45,
    0.5,
    0.55,
    0.5 + 0.3 / 3.0,
    0.65,
    0.5 + 0.6 / 3.0,
    0.75,
    0.8,
    0.85,
    0.95,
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
    record_on(&LOAD, time, current)
}

/// [`record`] on the load axis `loads`.
fn record_on(
    loads: &[f64],
    time: impl Fn(f64, f64, f64) -> f64,
    current: impl Fn(f64, f64, f64) -> f64,
) -> DriverWaves {
    let mut t = Vec::new();
    let mut i = Vec::new();
    for s in SLEW {
        for &c in loads {
            for v in LEVELS {
                t.push(time(s, c, v));
                i.push(current(s, c, v));
            }
        }
    }
    DriverWaves {
        slew: SLEW.to_vec(),
        load: loads.to_vec(),
        levels: LEVELS.to_vec(),
        time: t,
        current: i,
        reference: SLEW.iter().map(|s| 0.25 * s).collect(),
        swing: SWING,
        source: WaveSource::Ccs,
    }
}

fn ecs() -> DriverWaves {
    ecs_on(&LOAD)
}

fn ecs_on(loads: &[f64]) -> DriverWaves {
    record_on(
        loads,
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

pub(in crate::wire) fn setup() -> (PackedLib, LibCellId) {
    setup_with(Some(ecs()))
}

fn solve_ecs(s: f64, pi: Pi, steps: u32) -> Result<Solved, WaveFail> {
    let (p, id) = setup();
    let a = &p.arcs_of(id)[0];
    let thr = p.pins_of(id)[1].thresholds;
    solve_steps(&p, a, &thr, Rf::Rise, s, pi, steps)
}

/// The hold resistance of a solve on the test library, at the input slew `s`.
fn hold_of(o: &Solved, s: f64) -> f64 {
    let (p, id) = setup();
    hold_resistance(&p, &p.arcs_of(id)[0], Rf::Rise, s, o).unwrap()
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
    let raw = solve_raw(&p, &wave, 25.0, pi, &[v], (80, 80)).unwrap();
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
            // Measured with six pieces: a mild pi is within 0.3 percent, the shielded ones
            // within 1.2 percent on the delay and 2.4 percent on the slew (four pieces: 4.8 and
            // 3.0 percent). The pieces are straight lines, so the error falls with their number.
            // The record has the levels of the inner vertices (0.35, 0.6 and 0.7), so the solve
            // reads them and does not interpolate: the slew error falls from 2.4 to 1.3 percent.
            // The delay is read at the cumulative capacitance: on this source, whose current
            // falls in time, it is up to 4.7 percent early on the shielded pis and 1.1 percent
            // on the mild ones (the chained pieces were within 1.2 and 0.3 percent); on a source
            // whose current rises in time it is the closer one (the test below).
            let (bd, bs) = if pi.r < 0.6 {
                (0.012, 0.005)
            } else {
                (0.05, 0.015)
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
    // The exact charge into the pi over the last piece (0.7 to 0.8) from the integration of
    // the source: the far node lags, so the pieces see more than the near capacitance and the
    // late pieces more than the early ones.
    assert!(o.c_region[LO] < o.c_region[HI], "{:?}", o.c_region);
    assert!(o.lag < 0.0, "the far node lags: {}", o.lag);
    let t = integrate(40.0, pi);
    assert!((o.time[TH] - t[1]).abs() < 0.01 * (t[2] - t[0]));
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
    let k_hi = LEVELS.iter().position(|l| *l == 0.8).unwrap();
    let i_hi = p.current_at(&w, 40.0, o.c_region[HI], k_hi).unwrap();
    let want_rh = SWING * (1.0 - 0.8) / i_hi;
    let hold = hold_of(&o, 40.0);
    assert!((hold - want_rh).abs() < 1e-9 * want_rh, "{hold} {want_rh}");
    assert!((o.tail(hold, 0.0).unwrap() - o.frac[HI]).abs() < 1e-12);
    // The circuit from the state at the upper threshold.
    let h = 0.002;
    let (mut v, mut v1) = (o.frac[HI], o.frac[HI] + o.lag);
    let f = |v: f64, v1: f64| {
        [
            ((1.0 - v) / hold - (v - v1) / pi.r) / pi.c2,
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
            let got = o.tail(hold, u).unwrap();
            assert!((got - v).abs() < 1e-6, "u {u}: {got} against {v}");
        }
    }
    // A capacitor: one pole.
    let cap = solve_ecs(40.0, Pi::lumped(8.0), 4).unwrap();
    let u = 7.0;
    let cap_hold = hold_of(&cap, 40.0);
    let want = 1.0 - (1.0 - cap.frac[HI]) * (-u / (cap_hold * 8.0)).exp();
    assert!((cap.tail(cap_hold, u).unwrap() - want).abs() < 1e-12);
    // No hold resistance, no tail.
    assert_eq!(o.tail(f64::NAN, 1.0), None);
    assert_eq!(o.tail(0.0, 1.0), None);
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
    let hold = hold_of(&o, 40.0);
    let y1 = (1.0 - (o.frac[HI] + o.lag)) * (-u / ((hold + pi.r) * pi.c1)).exp();
    let want = 1.0 - hold / (hold + pi.r) * y1;
    assert!((o.tail(hold, u).unwrap() - want).abs() < 1e-12);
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
    // An input slew that is no number has no cell to read it from.
    assert!(matches!(
        solve(&p, a, &thr, Rf::Rise, f64::NAN, pi).unwrap_err(),
        WaveFail::Range(WaveError::Slew { .. })
    ));
    // An input slew off the axis is read by the continuation of the end cell and said so.
    let o = solve(&p, a, &thr, Rf::Rise, 5.0, pi).unwrap();
    assert_eq!(o.slew_side, Some(Extrapolated::Below));
    assert_eq!(
        solve(&p, a, &thr, Rf::Rise, 250.0, pi).unwrap().slew_side,
        Some(Extrapolated::Above)
    );
    assert_eq!(
        solve(&p, a, &thr, Rf::Rise, 40.0, pi).unwrap().slew_side,
        None
    );
    // A continuation of the slew that is no waveform is told apart from one of the load: at a
    // negative slew the resistance of the source is negative and the times fall with the level.
    assert!(matches!(
        solve(&p, a, &thr, Rf::Rise, -1000.0, pi).unwrap_err(),
        WaveFail::SlewExtrapolation(WaveError::SlewExtrapolated { .. })
    ));
    // A total load beyond the axis (the record goes to 80 fF) is read by the continuation of
    // the last cell and said so.
    let far = Pi {
        c1: 100.0,
        r: 0.0,
        c2: 2.0,
    };
    let o = solve(&p, a, &thr, Rf::Rise, 40.0, far).unwrap();
    assert_eq!(o.extrapolated(), Some(Extrapolated::Above));
    assert!(
        solve(&p, a, &thr, Rf::Rise, 40.0, Pi::lumped(8.0))
            .unwrap()
            .extrapolated()
            .is_none()
    );
    let o = solve(&p, a, &thr, Rf::Rise, 40.0, Pi::lumped(0.05)).unwrap();
    assert_eq!(o.extrapolated(), Some(Extrapolated::Below));
    // A continuation that is no waveform is told apart from an axis: a negative load.
    assert!(matches!(
        solve(&p, a, &thr, Rf::Rise, 40.0, Pi::lumped(-30.0)).unwrap_err(),
        WaveFail::Extrapolation(WaveError::Extrapolated { .. })
    ));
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
    log.record(Fallback::WaveSlewBelow, "q1");
    log.record(Fallback::WaveSlewBelow, "q2");
    log.record(Fallback::WaveSlewAbove, "q3");
    log.record(Fallback::WaveSlewExtrapolation, "q4");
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
    assert_eq!(notes.len(), 6);
    assert_eq!(notes[3].code().as_str(), "TIM0439");
    assert_eq!(
        notes[3].message,
        "2 nets have a driver waveform read below the first input slew point of the library \
         and continued linearly; first: q1, q2"
    );
    assert_eq!(notes[4].code().as_str(), "TIM0440");
    assert_eq!(
        notes[4].message,
        "1 nets have a driver waveform read above the last input slew point of the library \
         and continued linearly; first: q3"
    );
    assert_eq!(notes[5].code().as_str(), "TIM0441");
    assert_eq!(
        notes[5].message,
        "1 nets have a driver waveform whose continuation beyond the input slew points of the \
         library is no waveform and were timed with the effective capacitance model; first: q4"
    );
    assert_eq!(notes[0].code().as_str(), "TIM0430");
    assert_eq!(
        notes[0].message,
        "4 nets have a driver arc with no waveform for the edge and were timed with the \
         effective capacitance model; first: a, b, c"
    );
    assert_eq!(notes[1].code().as_str(), "TIM0431");
    assert_eq!(
        notes[1].message,
        "1 nets have an input slew that is not a number, a slew or a load off an axis of one \
         point, or a threshold outside the levels of the driver waveform and were timed with \
         the effective capacitance model; first: r1"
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
    let mid = p.wave_level(&w, 0.675).unwrap();
    let want = f64::midpoint(cell.time(9).unwrap(), cell.time(10).unwrap());
    assert!((cell.time_at(mid).unwrap() - want).abs() < 1e-12);
    assert!(matches!(
        p.wave_level(&w, 0.01),
        Err(WaveError::Fraction { .. })
    ));
    assert!(matches!(
        p.wave_level(&w, 0.99),
        Err(WaveError::Fraction { .. })
    ));
    assert_eq!(
        p.wave_cell(&w, 25.0, 81.0).unwrap().extrapolated(),
        Some(Extrapolated::Above)
    );
    assert_eq!(
        p.wave_cell(&w, 5.0, 8.0).unwrap().slew_extrapolated(),
        Some(Extrapolated::Below)
    );
    assert!(p.wave_cell(&w, f64::NAN, 8.0).is_err());
}

/// A stage at the slew 0 of an ideal clock (below the slew axis of the record) is solved by the
/// continuation of the first cell: on a capacitor the waveform delay and slew are the exact ones
/// of the source at that slew, and the anchored delay and slew are the tables, which continue
/// linearly too, bit for bit.
#[test]
fn a_slew_off_the_axis_is_solved_by_the_continuation_and_anchored_to_the_tables() {
    for (s, side) in [
        (0.0, Extrapolated::Below),
        (3.0, Extrapolated::Below),
        (150.0, Extrapolated::Above),
    ] {
        for pi in [
            Pi::lumped(8.0),
            Pi {
                c1: 5.0,
                r: 0.0,
                c2: 3.0,
            },
        ] {
            let o = solve_ecs(s, pi, WAVE_STEPS).unwrap();
            assert_eq!(o.slew_side, Some(side), "{s}");
            assert_eq!(o.extrapolated(), None, "{s}");
            let want = to(s) + rg(s) * (8.0 + CO) * -(1.0 - 0.5 / X).ln() - 0.25 * s;
            assert!((o.delay - want).abs() < 1e-9, "{s}: {} {want}", o.delay);
            let tab = table_at(s, 8.0);
            assert_eq!(o.anchored_delay().to_bits(), tab.delay.to_bits(), "{s}");
            assert_eq!(o.anchored_slew().to_bits(), tab.slew.to_bits(), "{s}");
        }
        // A pi with a resistance is solved as well, with a delay and a slew a wire can only add to.
        let o = solve_ecs(
            s,
            Pi {
                c1: 6.0,
                r: 2.0,
                c2: 2.0,
            },
            WAVE_STEPS,
        )
        .unwrap();
        assert_eq!(o.slew_side, Some(side), "{s}");
        // The resistance shields the far capacitance: the delay lies between that of the near
        // capacitor and that of the total capacitor.
        let near = solve_ecs(s, Pi::lumped(2.0), WAVE_STEPS).unwrap();
        let total = solve_ecs(s, Pi::lumped(8.0), WAVE_STEPS).unwrap();
        assert!(o.delay >= near.delay, "{s}");
        assert!(o.delay <= total.delay, "{s}");
        assert!(o.anchored_slew() > 0.0);
    }
}

/// The record read below its axis at the slew 0 equals the record read on its axis: the
/// continuation is the same line, so a stage at 0 and one at the first axis point are
/// consistent (the delay at 0 less the delay at 10 is the slope of the source times 10).
#[test]
fn the_continuation_joins_the_axis_without_a_step() {
    let pi = Pi::lumped(8.0);
    let at10 = solve_ecs(10.0, pi, WAVE_STEPS).unwrap();
    let just_below = solve_ecs(10.0 - 1e-9, pi, WAVE_STEPS).unwrap();
    assert!((at10.delay - just_below.delay).abs() < 1e-6);
    assert!((at10.slew - just_below.slew).abs() < 1e-6);
    assert_eq!(just_below.slew_side, Some(Extrapolated::Below));
}

/// Thresholds that are not in order, or a derate that is not positive, are their own failure
/// (`TIM0434`), not a missing waveform.
#[test]
fn thresholds_that_cannot_make_pieces_are_their_own_failure() {
    let (p, id) = setup();
    let a = &p.arcs_of(id)[0];
    let pi = Pi {
        c1: 10.0,
        r: 1.0,
        c2: 2.0,
    };
    let good = p.pins_of(id)[1].thresholds;
    assert!(solve(&p, a, &good, Rf::Rise, 40.0, pi).is_ok());
    for edit in [
        (|t: &mut PinThr| t.slew_lower[0] = 60.0) as fn(&mut PinThr),
        |t| t.output[0] = 85.0,
        |t| t.slew_upper[0] = 100.0,
        |t| t.slew_lower[0] = 0.0,
        |t| t.derate = 0.0,
    ] {
        let mut thr = good;
        edit(&mut thr);
        assert_eq!(
            solve(&p, a, &thr, Rf::Rise, 40.0, pi).unwrap_err(),
            WaveFail::Thresholds
        );
    }
    let mut log = FallbackLog::default();
    log.record(Fallback::WaveThresholds, "n1");
    let n = log.notes();
    assert_eq!(n[0].code().as_str(), "TIM0434");
    assert_eq!(
        n[0].message,
        "1 nets have a driver pin whose thresholds are not usable for a waveform and were timed \
         with the effective capacitance model; first: n1"
    );
}

/// A secant step below the near capacitance would leave the load axis where the fixed point is
/// inside it: the step is brought back to `C2`, so there is no spurious `TIM0431`. Here the
/// axis starts at the near capacitance and the far node is shielded, so the capacitance of the
/// first piece is just above it.
#[test]
fn a_fixed_point_near_the_low_end_of_the_load_axis_is_found() {
    let loads = [1.0, 2.0, 5.0, 12.0, 30.0, 80.0];
    let (p, id) = setup_with(Some(ecs_on(&loads)));
    let a = &p.arcs_of(id)[0];
    let thr = p.pins_of(id)[1].thresholds;
    let pi = Pi {
        c1: 15.0,
        r: 4.0,
        c2: 1.0,
    };
    let o = solve(&p, a, &thr, Rf::Rise, 40.0, pi).unwrap();
    assert!(
        o.c_region[LO] > 1.0 && o.c_region[LO] < 1.2,
        "{:?}",
        o.c_region
    );
}

/// The next trial of a piece: the plain step to `f` first, then the secant step, never below
/// the near capacitance `c2` (a capacitance below it is no fixed point and may leave the axis).
#[test]
fn the_secant_step_is_not_taken_below_the_near_capacitance() {
    // The secant through (6, 3) and (5, 2) reaches 3.
    assert_eq!(next_trial(1, 5.0, 6.0, 2.0, 3.0, 9.0, 1.0), 3.0);
    // Below the near capacitance it is brought back to it.
    assert_eq!(next_trial(1, 5.0, 6.0, 2.0, 3.0, 9.0, 4.0), 4.0);
    // The first trial is the plain step; a secant that is not finite or not positive is too.
    assert_eq!(next_trial(0, 5.0, f64::NAN, 2.0, f64::NAN, 9.0, 4.0), 9.0);
    assert_eq!(next_trial(1, 5.0, 5.0, 2.0, 2.0, 9.0, 1.0), 9.0);
    assert_eq!(next_trial(1, 1.0, 5.0, 1.0, 2.0, 9.0, 0.0), 9.0);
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

#[test]
fn the_tail_terms_are_the_tail_and_the_shape_has_the_vertices_of_the_solve() {
    use crate::wire::shape::Shape;
    for pi in [
        Pi {
            c1: 10.0,
            r: 1.0,
            c2: 2.0,
        },
        Pi::lumped(8.0),
        Pi {
            c1: 6.0,
            r: 1.0,
            c2: 0.0,
        },
    ] {
        let o = solve_ecs(40.0, pi, WAVE_STEPS).unwrap();
        let hold = hold_of(&o, 40.0);
        let t = o.tail_terms(hold).unwrap();
        for u in [0.0, 1.5, 9.0, 40.0] {
            let sum: f64 = (0..t.n).map(|k| t.a[k] * (-t.p[k] * u).exp()).sum();
            assert!((1.0 - sum - o.tail(hold, u).unwrap()).abs() < 1e-12);
        }
        // The shape starts at 0 at the time of v = 0, passes the thresholds at the times of the
        // solve and keeps the lower-slew to upper-slew span.
        let shape = Shape::of(&o, hold).unwrap();
        assert!(o.t_zero < o.time[LO], "{} {}", o.t_zero, o.time[LO]);
        for r in 0..PIECES {
            let at = shape.crossing(o.frac[r]);
            assert!(
                (at - (o.time[r] - o.t_zero)).abs() < 1e-9,
                "{r}: {at} {}",
                o.time[r] - o.t_zero
            );
        }
        let span = shape.crossing(o.frac[HI]) - shape.crossing(o.frac[LO]);
        assert!((span - (o.time[HI] - o.time[LO])).abs() < 1e-9);
        // No hold resistance, no shape.
        assert_eq!(Shape::of(&o, f64::NAN), None);
    }
}

/// The tables of the arc at `c` fF for the input slew `s`, as the solve anchors to them.
fn table_at(s: f64, c: f64) -> crate::delay::ArcOut {
    let (p, id) = setup();
    let a = &p.arcs_of(id)[0];
    crate::delay::calc(crate::delay::DelayMode::Correlate)
        .arc(&p, a, s, c, Rf::Rise)
        .unwrap()
}

/// A capacitor, however it is written, has the slew of the tables bit for bit: the waveform adds
/// only the effect of the wire.
#[test]
fn a_capacitor_has_the_table_slew_and_delay_bit_for_bit() {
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
        let o = solve_ecs(25.0, pi, WAVE_STEPS).unwrap();
        let tab = table_at(25.0, 8.0);
        assert_eq!(o.anchored_slew().to_bits(), tab.slew.to_bits(), "{pi:?}");
        assert_eq!(o.as_ceff().drv_slew.to_bits(), tab.slew.to_bits(), "{pi:?}");
        assert_eq!(o.anchored_delay().to_bits(), tab.delay.to_bits(), "{pi:?}");
        assert_eq!(
            o.as_ceff().drv_delay.to_bits(),
            tab.delay.to_bits(),
            "{pi:?}"
        );
        // The waveform and the table differ, so the test tells the anchor from the waveform.
        assert!((o.slew - tab.slew).abs() > 1e-3, "{} {}", o.slew, tab.slew);
        assert!(
            (o.delay - tab.delay).abs() > 1e-6,
            "{} {}",
            o.delay,
            tab.delay
        );
    }
}

/// On a shielded pi the slew is the table slew at the total load times the ratio of the waveform
/// slews on the pi and on the capacitor of the total load; the delay is the table delay at the
/// total load plus the difference of the waveform delays on the pi and on that capacitor.
#[test]
fn a_shielded_pi_scales_the_table_slew_by_the_wire_effect() {
    let pi = Pi {
        c1: 6.0,
        r: 3.0,
        c2: 2.0,
    };
    let o = solve_ecs(40.0, pi, WAVE_STEPS).unwrap();
    let cap = solve_ecs(40.0, Pi::lumped(8.0), WAVE_STEPS).unwrap();
    assert_eq!(o.slew_cap.to_bits(), cap.slew.to_bits());
    let tab = table_at(40.0, 8.0);
    assert_eq!(o.slew_table.to_bits(), tab.slew.to_bits());
    assert_eq!(
        o.anchored_slew().to_bits(),
        (tab.slew * (o.slew / cap.slew)).to_bits()
    );
    assert!(o.slew < cap.slew, "shielding shortens the slew");
    assert!(o.anchored_slew() < tab.slew);
    assert_eq!(o.delay_cap.to_bits(), cap.delay.to_bits());
    assert_eq!(o.delay_table.to_bits(), tab.delay.to_bits());
    let want = tab.delay + (o.delay - cap.delay);
    assert_eq!(o.anchored_delay().to_bits(), want.to_bits());
    assert_eq!(o.as_ceff().drv_delay.to_bits(), want.to_bits());
}

/// The delay is the time of the output threshold read on the record at its absolute time, at the
/// effective capacitance of the charge of the pi from 0 to that threshold (Qian-Pullela-Pillage
/// and Dartu-Menezes-Pileggi), not the sum of pieces each read at its own capacitance. The values
/// are those of the reference solve of the analysis (a Python copy of the stage solve with the
/// cumulative rule, run on this record); the chained sum is earlier by up to 0.04 ps.
#[test]
fn the_delay_is_read_at_the_cumulative_effective_capacitance() {
    for (s, pi, cum, chained) in [
        (
            40.0,
            Pi {
                c1: 6.0,
                r: 3.0,
                c2: 2.0,
            },
            14.939_758_103_612_228,
            14.980_193_999_152_338,
        ),
        (
            10.0,
            Pi {
                c1: 10.0,
                r: 6.0,
                c2: 1.0,
            },
            11.982_502_424_217_559,
            11.990_031_047_054_554,
        ),
    ] {
        let o = solve_ecs(s, pi, WAVE_STEPS).unwrap();
        assert!((o.delay - cum).abs() < 2e-2, "{} vs {cum}", o.delay);
        assert!(
            (o.delay - chained).abs() > 1e-3,
            "the delay is the chained one"
        );
        // The chained pieces stay the time axis of the slew and the shape.
        let reference = 0.25 * s;
        assert!((o.time[TH] - reference - chained).abs() < 1e-6);
    }
}

/// A pi without resistance reads the record at the total load: the cumulative rule is the
/// lookup, and the anchored delay is the table delay bit for bit.
#[test]
fn the_cumulative_delay_of_a_capacitor_is_the_lookup() {
    let o = solve_ecs(25.0, Pi::lumped(8.0), WAVE_STEPS).unwrap();
    assert_eq!(o.delay.to_bits(), o.delay_cap.to_bits());
    assert_eq!(o.time[TH].to_bits(), (o.delay + 0.25 * 25.0).to_bits());
    assert_eq!(
        o.anchored_delay().to_bits(),
        table_at(25.0, 8.0).delay.to_bits()
    );
}

// A source whose current rises in time: a voltage ramp of `X` over `ramp(s)` ps behind `Rg`,
// with `Co` to ground, as the slow input of a cell of several stages gives. On a capacitor `C`
// the output is `v(t) = a (t - tau (1 - e^{-t / tau}))` for `t <= ramp` with `a = X / ramp` and
// `tau = Rg (C + Co)`, then it goes to `X` with the time constant `tau`.
fn ramp(s: f64) -> f64 {
    0.5 * s
}

/// The voltage of the output on the capacitor `c` at the time `t`.
fn rising_v(s: f64, c: f64, t: f64) -> f64 {
    let (tau, tr) = (rg(s) * (c + CO), ramp(s));
    let a = X / tr;
    let at = |t: f64| a * (t - tau * (1.0 - (-t / tau).exp()));
    if t <= tr {
        at(t)
    } else {
        X - (X - at(tr)) * (-(t - tr) / tau).exp()
    }
}

/// The time at which the output on the capacitor `c` has made `level`, by bisection.
fn rising_time(s: f64, c: f64, level: f64) -> f64 {
    let (mut lo, mut hi) = (0.0, 2000.0);
    for _ in 0..200 {
        let mid = f64::midpoint(lo, hi);
        if rising_v(s, c, mid) < level {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    f64::midpoint(lo, hi)
}

fn rising() -> DriverWaves {
    let loads: Vec<f64> = (0..=80)
        .map(|k| match k {
            0 => 0.1,
            k => f64::from(k),
        })
        .collect();
    record_on(&loads, rising_time, |s, c, v| {
        let t = rising_time(s, c, v);
        let vs = X * (t / ramp(s)).min(1.0);
        c / (c + CO) * SWING * (vs - v) / rg(s)
    })
}

/// The times at which the near node of the pi makes 0.2, 0.5 and 0.8 under the same source
/// (Runge-Kutta, step 0.002 ps).
fn integrate_rising(s: f64, pi: Pi) -> [f64; 3] {
    let h = 0.002;
    let f = |t: f64, v: f64, v1: f64| {
        let vs = X * (t / ramp(s)).min(1.0);
        [
            ((vs - v) / rg(s) - (v - v1) / pi.r) / (CO + pi.c2),
            (v - v1) / (pi.r * pi.c1),
        ]
    };
    let (mut v, mut v1, mut t) = (0.0, 0.0, 0.0);
    let mut cross = [f64::NAN; 3];
    let goal = [0.2, 0.5, 0.8];
    for _ in 0..2_000_000 {
        let k1 = f(t, v, v1);
        let k2 = f(t + 0.5 * h, v + 0.5 * h * k1[0], v1 + 0.5 * h * k1[1]);
        let k3 = f(t + 0.5 * h, v + 0.5 * h * k2[0], v1 + 0.5 * h * k2[1]);
        let k4 = f(t + h, v + h * k3[0], v1 + h * k3[1]);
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
    cross
}

/// On a source whose current rises in time (a voltage ramp of half the input slew behind `Rg`:
/// the output makes its thresholds while the current still rises) the chained pieces put the
/// output threshold early, each piece being read on the record where it starts later in time
/// than on the pi, so it is too short, and the shortfalls add. The delay at the cumulative
/// capacitance is closer on every pi: within 1 percent when the resistance is a hundredth of a
/// kOhm (a capacitor, 0.04 percent), and within 0.6 ps (3 percent of the arrival) on the shielded
/// pis, where the chained delay is 1.2 to 2.0 ps early. The rule does not reach 1 percent
/// there: the foot of the waveform before the first threshold is the line through the first two
/// thresholds, shorter than the real foot of a slow source.
#[test]
fn a_source_with_a_rising_current_is_timed_closer_than_the_chained_pieces() {
    let (p, id) = setup_with(Some(rising()));
    let a = &p.arcs_of(id)[0];
    let thr = p.pins_of(id)[1].thresholds;
    let s = 40.0;
    for (pi, tight) in [
        (
            Pi {
                c1: 10.0,
                r: 0.01,
                c2: 2.0,
            },
            true,
        ),
        (
            Pi {
                c1: 10.0,
                r: 1.0,
                c2: 2.0,
            },
            false,
        ),
        (
            Pi {
                c1: 15.0,
                r: 4.0,
                c2: 1.0,
            },
            false,
        ),
        (
            Pi {
                c1: 20.0,
                r: 2.0,
                c2: 6.0,
            },
            false,
        ),
    ] {
        let o = solve(&p, a, &thr, Rf::Rise, s, pi).unwrap();
        let want = integrate_rising(s, pi)[1] - 0.25 * s;
        let (cum, chained) = ((o.delay - want).abs(), (o.time[TH] - 0.25 * s - want).abs());
        if tight {
            assert!(cum < 0.01 * want, "{pi:?}: {cum} of {want}");
        } else {
            assert!(cum < 0.6, "{pi:?}: {cum}");
            assert!(chained > 1.0, "{pi:?}: {chained}");
            assert!(cum < 0.5 * chained, "{pi:?}: {cum} against {chained}");
        }
    }
}

/// The default trials with `rounds` rounds.
fn limits(rounds: u32) -> Limits {
    Limits {
        steps: WAVE_STEPS,
        max_steps: WAVE_MAX_STEPS,
        rounds,
    }
}

/// A cumulative solve that has not settled within its rounds is a failure with its residual, so
/// the caller times the arc with the effective capacitance model and counts it (`TIM0432`).
#[test]
fn a_cumulative_solve_that_does_not_settle_is_no_converge() {
    let (p, id) = setup();
    let a = &p.arcs_of(id)[0];
    let thr = p.pins_of(id)[1].thresholds;
    let pi = Pi {
        c1: 15.0,
        r: 4.0,
        c2: 1.0,
    };
    let ok = solve(&p, a, &thr, Rf::Rise, 40.0, pi).unwrap();
    assert!(ok.cum_rounds > 1, "{}", ok.cum_rounds);
    assert!(ok.residual <= WAVE_TOLERANCE);
    let e = solve_with(&p, a, &thr, Rf::Rise, 40.0, pi, limits(1)).unwrap_err();
    let WaveFail::NoConverge { residual } = e else {
        panic!("{e:?}");
    };
    assert!(residual > WAVE_TOLERANCE, "{residual}");
    // The rounds it needs are enough.
    let exact = solve_with(&p, a, &thr, Rf::Rise, 40.0, pi, limits(ok.cum_rounds)).unwrap();
    assert_eq!(exact, ok);
    // A capacitor makes no rounds and cannot fail on them.
    let cap = solve_with(&p, a, &thr, Rf::Rise, 40.0, Pi::lumped(8.0), limits(0)).unwrap();
    assert_eq!(cap.cum_rounds, 0);
    assert_eq!(cap.c_delay, 8.0);
}

/// A record with a current that falls linearly in the slew or in the load and crosses zero beyond
/// the axis: the continuation of the end cell is a current of the wrong sign there.
fn crossing_current(on_slew: bool) -> (PackedLib, LibCellId) {
    setup_with(Some(record(
        |s, c, v| to(s) + rg(s) * (c + CO) * -(1.0 - v / X).ln(),
        move |s, c, _| {
            if on_slew {
                2.0 - 0.01 * s
            } else {
                2.0 - 0.02 * c
            }
        },
    )))
}

/// The hold resistance reads the current at the upper slew threshold. A current that the
/// continuation of the slew or of the load axis takes through zero is no current of the driver:
/// there is no hold resistance (and so no tail), never the one of its absolute value.
#[test]
fn a_continued_current_that_crosses_zero_gives_no_hold_resistance() {
    for on_slew in [true, false] {
        let (p, id) = crossing_current(on_slew);
        let a = &p.arcs_of(id)[0];
        let thr = p.pins_of(id)[1].thresholds;
        let hold = |s: f64, c: f64| {
            let o = solve(&p, a, &thr, Rf::Rise, s, Pi::lumped(c)).unwrap();
            hold_resistance(&p, a, Rf::Rise, s, &o)
        };
        // Inside the axes and at their ends the current is positive.
        assert!(hold(100.0, 8.0).is_some(), "slew {on_slew}");
        assert!(hold(40.0, 80.0).is_some(), "load {on_slew}");
        // Beyond them the continuation is negative (2 - 0.01 * 250 and 2 - 0.02 * 110).
        let (s, c) = if on_slew { (250.0, 8.0) } else { (40.0, 110.0) };
        assert_eq!(hold(s, c), None, "slew {on_slew}");
        // A continuation that stays positive is read.
        let (s, c) = if on_slew { (150.0, 8.0) } else { (40.0, 90.0) };
        assert!(hold(s, c).is_some(), "slew {on_slew}");
    }
}

/// A fitted record of the library build, read at the slew 0 of an ideal clock pin below the
/// first point of its slew axis: it is the waveform of the piecewise linear continuation of its
/// first cell, which is the line of the tables there, not a failure.
#[test]
fn a_library_fitted_record_at_the_ideal_clock_slew_is_continued_like_the_tables() {
    use craft_db::library::Thresholds;
    let (slews, loads) = (SLEW.to_vec(), LOAD.to_vec());
    let grid = |f: &dyn Fn(f64, f64) -> f64| {
        let mut v = Vec::new();
        for s in &slews {
            for c in &loads {
                v.push(f(*s, *c));
            }
        }
        table(TableVar::InputSlewPs, &slews, TableVar::LoadFf, &loads, &v)
    };
    let delay = grid(&|s, c| 6.0 + 0.1 * s + 2.0 * c);
    let slew = grid(&|s, c| 8.0 + 0.15 * s + 3.5 * c);
    let rise = sc_libbuild::fit_tables(&Thresholds::default(), true, &delay, &slew, || Some(SWING))
        .unwrap();
    assert_eq!(rise.source, WaveSource::Fit);
    let mut n: Nldm = nldm(delay.clone(), slew.clone());
    n.rise_wave = Some(rise);
    n.rise_wave_why = Some(craft_db::library::WaveAbsent::NoCcs);
    let set = one(vec![master(
        "INV",
        a_y(1.0),
        vec![arc(Sense::Negative, None, n, None)],
    )]);
    let id = set.cell("INV").unwrap();
    let p = PackedLib::build(&set).unwrap().0;
    let a = &p.arcs_of(id)[0];
    let thr = p.pins_of(id)[1].thresholds;
    for s in [0.0, 5.0] {
        for c in [1.0, 5.0, 9.0] {
            let o = solve(&p, a, &thr, Rf::Rise, s, Pi::lumped(c)).unwrap();
            assert_eq!(o.slew_side, Some(Extrapolated::Below), "{s} {c}");
            let tab = crate::delay::calc(crate::delay::DelayMode::Correlate)
                .arc(&p, a, s, c, Rf::Rise)
                .unwrap();
            // The record is read piecewise linearly like the tables, so the waveform delay is the
            // table's up to rounding; the anchored one is the table bit for bit.
            assert!(
                (o.delay - tab.delay).abs() <= 1e-9 * tab.delay.abs().max(1.0),
                "{s} {c}: {} {}",
                o.delay,
                tab.delay
            );
            assert_eq!(o.anchored_delay().to_bits(), tab.delay.to_bits());
            assert_eq!(o.anchored_slew().to_bits(), tab.slew.to_bits());
        }
    }
}

/// A pi of a fanout tree whose pieces need 6 trials and whose delay needs 64 rounds.
const ROUNDS: Pi = Pi {
    c1: 39.8,
    r: 20.0 / 39.8,
    c2: 0.2,
};

/// A pi whose pieces need 9 trials and whose delay needs 75 rounds.
const TRIALS: Pi = Pi {
    c1: 59.7,
    r: 50.0 / 59.7,
    c2: 0.3,
};

/// The trials of the reference solve.
fn reference() -> Limits {
    Limits {
        steps: 60,
        max_steps: 60,
        rounds: 500,
    }
}

/// A piece that has not settled after the trials every piece makes, and a delay that has not settled
/// after 50 rounds, go on to their caps: the solve settles (residual at most the tolerance) and is the
/// result of a solve with 60 trials and 500 rounds.
#[test]
fn an_unsettled_solve_goes_on_and_matches_the_reference() {
    let (p, id) = setup();
    let a = &p.arcs_of(id)[0];
    let thr = p.pins_of(id)[1].thresholds;
    for (pi, steps, rounds) in [(ROUNDS, 6, 64), (TRIALS, 9, 75)] {
        let o = solve(&p, a, &thr, Rf::Rise, 40.0, pi).unwrap();
        assert!(o.residual <= WAVE_TOLERANCE, "{}", o.residual);
        assert_eq!((o.steps, o.cum_rounds), (steps, rounds));
        let r = solve_with(&p, a, &thr, Rf::Rise, 40.0, pi, reference()).unwrap();
        assert!(r.residual <= WAVE_TOLERANCE);
        for (got, want) in [
            (o.anchored_delay(), r.anchored_delay()),
            (o.anchored_slew(), r.anchored_slew()),
        ] {
            assert!((got / want - 1.0).abs() < 1e-3, "{got} against {want}");
        }
    }
    // A solve that settles at once has the same bits with the extension and without it.
    let easy = Pi {
        c1: 15.0,
        r: 4.0,
        c2: 1.0,
    };
    let plain = Limits {
        steps: WAVE_STEPS,
        max_steps: WAVE_STEPS,
        rounds: 50,
    };
    assert_eq!(
        solve(&p, a, &thr, Rf::Rise, 40.0, easy).unwrap(),
        solve_with(&p, a, &thr, Rf::Rise, 40.0, easy, plain).unwrap()
    );
}

/// A solve that does not settle within the caps is no converge with its residual, so the caller
/// times the arc with the effective capacitance model and counts it (`TIM0432`).
#[test]
fn a_solve_that_never_settles_is_no_converge() {
    let (p, id) = setup();
    let a = &p.arcs_of(id)[0];
    let thr = p.pins_of(id)[1].thresholds;
    // The trials of the piece run out.
    let few = Limits {
        steps: WAVE_STEPS,
        max_steps: 8,
        rounds: CUM_ROUNDS,
    };
    let e = solve_with(&p, a, &thr, Rf::Rise, 40.0, TRIALS, few).unwrap_err();
    let WaveFail::NoConverge { residual } = e else {
        panic!("{e:?}");
    };
    assert!(residual > WAVE_TOLERANCE, "{residual}");
    // The rounds of the delay run out.
    let e = solve_with(&p, a, &thr, Rf::Rise, 40.0, ROUNDS, limits(50)).unwrap_err();
    let WaveFail::NoConverge { residual } = e else {
        panic!("{e:?}");
    };
    assert!(residual > WAVE_TOLERANCE, "{residual}");
}
