//! The driver waveform on a pi model: the stage solve of the waveform model.
//!
//! The driver is read through its waveform record (`delay/wave.rs`): the time at which its output
//! has made a fraction `v` of the swing, and the current into the load there, per input slew and
//! load. The method is that of Garyfallou et al. (IEEE TVLSI 29(5), 2021, pp. 966 to 969,
//! "Garyfallou21"): the driving-point waveform is a piecewise linear ramp through the voltage
//! thresholds, each piece has its own effective capacitance (eq. 9, p. 967: the charge into the
//! load over the voltage step of the piece) and its own load in the table lookup (Alg. 1 to 3,
//! p. 968): the charge of a piece gives its capacitance, the capacitance gives the time the
//! piece takes.
//!
//! What is ours:
//! - The load is the pi `C2 - R - C1` of the net and the charge of a piece is the exact charge
//!   into it for the piecewise linear driving-point voltage built so far, not eq. (8), p. 967,
//!   which assumes one ramp from 0. On a piece `v(t) = v_a + m (t - t_a)` the far node follows
//!   `tau dv1/dt = v - v1` with `tau = R C1`, so with `d = v1 - v` its lag is
//!   `d(t) = -m tau + (d_a + m tau) e^{-(t - t_a)/tau}` and the charge of the piece is
//!   `C2 dv + C1 (dv + d_b - d_a)`. The lag at the end of a piece is the state the next piece
//!   starts from, so the capacitance of the far node is carried across the pieces. One
//!   exponential per piece; no time stepping.
//! - The thresholds of the pieces are `{0, lo, th, mid, hi}`: the lower slew threshold, the
//!   output threshold, the point halfway between the output and the upper slew threshold, and
//!   the upper slew threshold of the pin and edge (the paper uses three pieces up to the delay
//!   point; the slew needs the tail of the waveform up to `hi`, so there is one more piece).
//!   A threshold between two levels of the record is read by linear interpolation of the two
//!   levels.
//! - A piece takes the time `T(v_b; Ceff) - T(v_a; Ceff)` at its own capacitance, so the times
//!   of the pieces add up (the absolute time of the first threshold is read at the capacitance
//!   of the first piece). The piece from 0 starts at the time of `v = 0` found by extending the
//!   waveform at the capacitance of that piece linearly from its two first thresholds (the
//!   tables have no level at 0).
//! - The pieces are causal: the charge of a piece needs the far node at its start and its own
//!   duration. So one sweep in order solves each piece for its own capacitance, the fixed point
//!   of `C -> Q(duration at C) / dv`, by exactly [`WAVE_STEPS`] trials: a plain step from the
//!   total capacitance, then secant steps on `F(C) - C`; no early exit, so the result does not
//!   depend on any earlier solve. The residual is the largest `|F(C) - C| / C` of the last trial
//!   of a piece; above [`WAVE_TOLERANCE`] the solve did not converge. (Iterating all pieces
//!   together from the total capacitance, as the paper does, takes 6 to 10 steps on the test
//!   pis; the secant takes 4 to 5.)
//! - Delay: the time of the output threshold less the reference time of the input slew. Slew:
//!   the time between the slew thresholds over the derate. The 50 to 90 percent span scaled to
//!   the slew thresholds was measured against it on the ASAP7 CCS data and is worse (design page
//!   "Delay calculation", "Waveform model").
//! - A pi with `R = 0` or `C1 = 0` is a capacitor: every piece reads the record at the total
//!   capacitance, which is one lookup (not a fallback).
//! - After the upper slew threshold the driver is a hold resistance into the pi, as in Qian,
//!   Pullela and Pillage (IEEE TCAD 13(12), 1994, sec. IV, eq. 4.6 to 4.12, pp. 1532, 1533):
//!   `Rh = swing (1 - v_hi) / i(v_hi)`, the current at the upper slew threshold at the
//!   capacitance of the last piece. The voltage of the driving point after that point is the
//!   two-pole response of the pi behind `Rh` from the state at the end of the last piece
//!   ([`Solved::tail`], closed form).
//!
//! The lookups never extrapolate; a slew or capacitance outside the axes of the record is a
//! failure the caller turns into its fallback.
//!
//! Cost: a solve is `WAVE_STEPS * pieces` cell lookups (two binary searches, then reads of the
//! levels without a search) and one exponential per trial. It allocates nothing and
//! reads no other net, so a net's result depends on its own data only and the nets run in
//! parallel as before.

#![allow(
    clippy::many_single_char_names,
    reason = "the names of the waveform record, the pi and the thresholds"
)]

use super::ceff::{Case, CeffOut, exp_neg, progress};
use super::pi::Pi;
use crate::delay::wave::{LevelPos, WaveCell, WaveError, WaveRef};
use crate::delay::{ArcRec, PackedLib, PinThr};
use crate::types::Rf;

/// The trials of each piece. With 4 the residual of a shielded test pi is 0.8 to 1.4 thousandths,
/// with 5 it is under 6 ten-thousandths on all of them (`wave_tests.rs`; the paper reports 2.3
/// steps on average for its iteration of all pieces together, Garyfallou21 sec. V-B, p. 971).
/// Proposed, measured on the test pis only.
pub const WAVE_STEPS: u32 = 5;

/// The residual (`|F(C) - C| / C` of the last trial of a piece) above which the solve did not
/// converge. Proposed, not measured.
pub const WAVE_TOLERANCE: f64 = 1e-3;

/// The most thresholds of a solve (the fixed arrays of its stack).
const MAX_THRESHOLDS: usize = 8;

/// Why the waveform solve gave no result. The caller times the arc with the effective
/// capacitance model of DMP96 instead and counts the reason.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WaveFail {
    /// The arc has no waveform for the output edge.
    NoWave,
    /// The input slew, or the capacitance of a piece, or a threshold, lies outside the axes of
    /// the waveform: no value is extrapolated.
    Range(WaveError),
    /// The iteration ended with a residual above [`WAVE_TOLERANCE`], or a capacitance or a time
    /// of it was not finite or not positive. The residual is NaN in the second case.
    NoConverge {
        /// The largest `|F(C) - C| / C` of the last trial of a piece.
        residual: f64,
    },
}

/// The result of the waveform solve.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Solved {
    /// The delay of the driver in ps: the time of the output threshold less the reference time
    /// of the input slew.
    pub delay: f64,
    /// The slew of the driver in ps: the time between the slew thresholds over the derate.
    pub slew: f64,
    /// The case: [`Case::Capacitive`] for a pi without resistance or far capacitance, else
    /// [`Case::Pi`].
    pub case: Case,
    /// The effective capacitance of the piece that ends at the output threshold, fF.
    pub c_eff: f64,
    /// The effective capacitance of each piece, fF: the pieces end at the lower slew threshold,
    /// the output threshold, the point halfway to the upper slew threshold and the upper slew
    /// threshold.
    pub c_region: [f64; 4],
    /// The times of those four thresholds, ps on the time axis of the record.
    pub time: [f64; 4],
    /// The four thresholds as fractions of the swing made.
    pub frac: [f64; 4],
    /// The hold resistance after the upper slew threshold, kOhm; not finite when the record
    /// gives no positive current there.
    pub hold: f64,
    /// The lag `v1 - v` of the far node behind the driving point at the upper slew threshold,
    /// as a fraction of the swing (0 for a capacitor).
    pub lag: f64,
    /// The trials of each piece (0 for a capacitor).
    pub steps: u32,
    /// The largest `|F(C) - C| / C` of the last trial of a piece (0 for a capacitor).
    pub residual: f64,
    /// The load.
    pub pi: Pi,
}

/// The result of one solve over given thresholds, before the thresholds are named.
struct Raw {
    /// The capacitance of each piece.
    c: [f64; MAX_THRESHOLDS],
    /// The duration of each piece, ps; the first piece is the one from 0.
    dur: [f64; MAX_THRESHOLDS],
    /// The time of the first threshold, ps.
    t0: f64,
    /// The lag of the far node at the last threshold.
    lag: f64,
    steps: u32,
    residual: f64,
    capacitive: bool,
}

impl Raw {
    /// The time of threshold `r`.
    fn time(&self, r: usize) -> f64 {
        self.t0 + self.dur[1..=r].iter().sum::<f64>()
    }
}

/// One linear piece of the driving-point voltage: the voltage rises by `dv` (a fraction of the
/// swing) in `dt` ps and the far node starts with the lag `d = v1 - v`. Returns the charge into
/// the pi over the piece (fF times the fraction) and the lag at its end.
fn advance(pi: Pi, dv: f64, dt: f64, d: f64) -> (f64, f64) {
    let tau = pi.r * pi.c1;
    let m = dv / dt;
    let d_end = -m * tau + (d + m * tau) * exp_neg(-dt / tau);
    (pi.c2 * dv + pi.c1 * (dv + d_end - d), d_end)
}

/// The slope of the waveform of `cell` in ps per unit of the swing near its start: between the
/// first two thresholds, or between the two lowest levels of the record for one threshold.
fn start_slope(
    lib: &PackedLib,
    w: &WaveRef,
    cell: &WaveCell<'_>,
    pos: &[LevelPos],
    v: &[f64],
) -> Result<f64, WaveError> {
    if v.len() > 1 {
        Ok((cell.time_at(pos[1])? - cell.time_at(pos[0])?) / (v[1] - v[0]))
    } else {
        let l = lib.wave_levels(w);
        let n = l.len().min(2);
        if n < 2 {
            return Ok(cell.time(0)? / l[0]);
        }
        Ok((cell.time(1)? - cell.time(0)?) / (l[1] - l[0]))
    }
}

/// The duration of piece `r` of the waveform of `cell`.
fn piece(
    lib: &PackedLib,
    w: &WaveRef,
    cell: &WaveCell<'_>,
    pos: &[LevelPos],
    v: &[f64],
    r: usize,
) -> Result<f64, WaveError> {
    if r == 0 {
        Ok(v[0] * start_slope(lib, w, cell, pos, v)?)
    } else {
        Ok(cell.time_at(pos[r])? - cell.time_at(pos[r - 1])?)
    }
}

/// The solve over the thresholds `v` (fractions of the swing, strictly increasing, in (0, 1)),
/// `steps` steps.
fn solve_raw(
    lib: &PackedLib,
    w: &WaveRef,
    in_slew: f64,
    pi: Pi,
    v: &[f64],
    steps: u32,
) -> Result<Raw, WaveFail> {
    let n = v.len();
    debug_assert!((1..=MAX_THRESHOLDS).contains(&n));
    let range = WaveFail::Range;
    let mut pos = [LevelPos { k: 0, f: 0.0 }; MAX_THRESHOLDS];
    for (p, x) in pos.iter_mut().zip(v) {
        *p = lib.wave_level(w, *x).map_err(range)?;
    }
    let pos = &pos[..n];
    let ctot = pi.total();
    let cell = lib.wave_cell(w, in_slew, ctot).map_err(range)?;
    let mut raw = Raw {
        c: [ctot; MAX_THRESHOLDS],
        dur: [0.0; MAX_THRESHOLDS],
        t0: cell.time_at(pos[0]).map_err(range)?,
        lag: 0.0,
        steps: 0,
        residual: 0.0,
        capacitive: !(pi.r > 0.0 && pi.c1 > 0.0),
    };
    for r in 0..n {
        raw.dur[r] = piece(lib, w, &cell, pos, v, r).map_err(range)?;
    }
    if raw.capacitive {
        return Ok(raw);
    }
    let not_converged = WaveFail::NoConverge { residual: f64::NAN };
    if steps == 0 {
        return Err(not_converged);
    }
    // The pieces are causal: the charge of a piece needs the far node at its start and its own
    // duration, so one sweep in order solves each piece for its own capacitance. The capacitance
    // of a piece is the fixed point of `C -> Q(duration at C) / dv`, found by `steps` trials: a
    // plain step from the total capacitance, then secant steps on `F(C) - C`. Every piece runs
    // all its trials.
    let mut d = 0.0;
    let mut v_a = 0.0;
    for r in 0..n {
        let dv = v[r] - v_a;
        let trial = |c: f64| -> Result<(f64, f64, f64), WaveFail> {
            let cell = lib.wave_cell(w, in_slew, c).map_err(range)?;
            let dur = piece(lib, w, &cell, pos, v, r).map_err(range)?;
            if !(dur.is_finite() && dur > 0.0) {
                return Err(not_converged);
            }
            let t0 = cell.time_at(pos[0]).map_err(range)?;
            Ok((advance(pi, dv, dur, d).0 / dv, dur, t0))
        };
        let (mut c, mut c_prev, mut h_prev) = (ctot, f64::NAN, f64::NAN);
        let (mut dur, mut t0, mut h) = (0.0, 0.0, f64::NAN);
        for step in 0..steps {
            let f;
            (f, dur, t0) = trial(c)?;
            h = f - c;
            if !h.is_finite() {
                return Err(not_converged);
            }
            let secant = c - h * (c - c_prev) / (h - h_prev);
            let next = if step > 0 && secant.is_finite() && secant > 0.0 {
                secant
            } else {
                f
            };
            if !(next.is_finite() && next > 0.0) {
                return Err(not_converged);
            }
            (c_prev, h_prev) = (c, h);
            if step + 1 < steps {
                c = next;
            }
        }
        if r == 0 {
            raw.t0 = t0;
        }
        raw.c[r] = c;
        raw.dur[r] = dur;
        raw.residual = raw.residual.max((h / c).abs());
        d = advance(pi, dv, dur, d).1;
        v_a = v[r];
    }
    raw.lag = d;
    raw.steps = steps;
    Ok(raw)
}

/// The waveform solve for arc `arc` of `lib`, output edge `out`, input slew `in_slew` and load
/// `pi`; `thr` are the thresholds of the output pin.
///
/// # Errors
/// [`WaveFail`] when the arc has no waveform for `out`, a lookup lies outside the axes, or the
/// iteration did not converge.
pub fn solve(
    lib: &PackedLib,
    arc: &ArcRec,
    thr: &PinThr,
    out: Rf,
    in_slew: f64,
    pi: Pi,
) -> Result<Solved, WaveFail> {
    solve_steps(lib, arc, thr, out, in_slew, pi, WAVE_STEPS)
}

/// [`solve`] with the number of steps given.
pub(crate) fn solve_steps(
    lib: &PackedLib,
    arc: &ArcRec,
    thr: &PinThr,
    out: Rf,
    in_slew: f64,
    pi: Pi,
    steps: u32,
) -> Result<Solved, WaveFail> {
    let w = arc.wave[out.idx()].as_ref().ok_or(WaveFail::NoWave)?;
    let fr = progress(thr, out);
    let frac = [fr.lo, fr.out, f64::midpoint(fr.out, fr.hi), fr.hi];
    if !(frac[0] > 0.0
        && frac[0] < frac[1]
        && frac[1] < frac[2]
        && frac[2] < frac[3]
        && frac[3] < 1.0
        && thr.derate > 0.0)
    {
        return Err(WaveFail::NoWave);
    }
    let raw = solve_raw(lib, w, in_slew, pi, &frac, steps)?;
    if raw.residual > WAVE_TOLERANCE {
        return Err(WaveFail::NoConverge {
            residual: raw.residual,
        });
    }
    let reference = lib.reference_at(w, in_slew).map_err(WaveFail::Range)?;
    let time = [raw.time(0), raw.time(1), raw.time(2), raw.time(3)];
    let c_region = [raw.c[0], raw.c[1], raw.c[2], raw.c[3]];
    // The current at the upper slew threshold at the capacitance of the last piece.
    let hold = lib
        .wave_cell(w, in_slew, c_region[3])
        .and_then(|c| c.current_at(lib.wave_level(w, frac[3])?))
        .map_or(f64::NAN, |i| w.swing * (1.0 - frac[3]) / i.abs());
    let solved = Solved {
        delay: time[1] - reference,
        slew: (time[3] - time[0]) / thr.derate,
        case: if raw.capacitive {
            Case::Capacitive
        } else {
            Case::Pi
        },
        c_eff: c_region[1],
        c_region,
        time,
        frac,
        hold,
        lag: raw.lag,
        steps: raw.steps,
        residual: raw.residual,
        pi,
    };
    if solved.delay.is_finite() && solved.slew.is_finite() && solved.slew >= 0.0 {
        Ok(solved)
    } else {
        Err(WaveFail::NoConverge { residual: f64::NAN })
    }
}

impl Solved {
    /// The result as the output of the effective capacitance model, for the one place that
    /// reads either.
    #[must_use]
    pub fn as_ceff(&self) -> CeffOut {
        CeffOut {
            c_eff: self.c_eff,
            drv_delay: self.delay,
            drv_slew: self.slew,
            case: self.case,
            fallback: None,
            slew_fallback: None,
            steps: self.steps,
            residual: self.residual,
            clamped: false,
            gain_clamped: false,
        }
    }

    /// The voltage of the driving point `u` ps after the upper slew threshold, as a fraction of
    /// the swing: the driver is the hold resistance towards the rail, the load is the pi, the
    /// state is that of the end of the last piece. `None` when the hold resistance is not
    /// positive and finite.
    ///
    /// The circuit is `Rh - C2 - R - C1`; with `y = 1 - v` at the two nodes, `y' = -A y` for
    /// `A = [[(1/Rh + 1/R)/C2, -1/(R C2)], [-1/(R C1), 1/(R C1)]]`, whose two poles are real.
    /// With `a = tr(A)/2` and `b^2 = a^2 - det(A)` the response is
    /// `e^{-a u} (cosh(b u) y0 - sinh(b u)/b (A - a) y0)`, written with the two exponentials
    /// `e^{-(a - b) u}` and `e^{-(a + b) u}`. With no near capacitance the driving point jumps
    /// to the divider of `Rh` and `R` on the far node.
    #[must_use]
    pub fn tail(&self, u: f64) -> Option<f64> {
        let (rh, pi) = (self.hold, self.pi);
        if !(rh.is_finite() && rh > 0.0) || u < 0.0 {
            return None;
        }
        let v_hi = self.frac[3];
        if self.case == Case::Capacitive {
            return Some(1.0 - (1.0 - v_hi) * exp_neg(-u / (rh * pi.total())));
        }
        let y1_0 = 1.0 - (v_hi + self.lag);
        if pi.c2 <= 0.0 {
            let y1 = y1_0 * exp_neg(-u / ((rh + pi.r) * pi.c1));
            return Some(1.0 - rh / (rh + pi.r) * y1);
        }
        let y0 = [1.0 - v_hi, y1_0];
        let m = [
            [(1.0 / rh + 1.0 / pi.r) / pi.c2, -1.0 / (pi.r * pi.c2)],
            [-1.0 / (pi.r * pi.c1), 1.0 / (pi.r * pi.c1)],
        ];
        let a = f64::midpoint(m[0][0], m[1][1]);
        let det = m[0][0] * m[1][1] - m[0][1] * m[1][0];
        let b = (a * a - det).max(0.0).sqrt();
        let (e1, e2) = (exp_neg(-(a - b) * u), exp_neg(-(a + b) * u));
        // `cosh(b u) e^{-a u}` and `sinh(b u) / b e^{-a u}`.
        let cosh = f64::midpoint(e1, e2);
        let sinh_over_b = if b * u < 1e-9 {
            u * exp_neg(-a * u)
        } else {
            0.5 * (e1 - e2) / b
        };
        let y_node = cosh * y0[0] - sinh_over_b * ((m[0][0] - a) * y0[0] + m[0][1] * y0[1]);
        Some(1.0 - y_node)
    }
}

#[cfg(test)]
#[path = "wave_tests.rs"]
mod tests;
