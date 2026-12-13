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
//! - The paper uses three pieces, `[0, lo]`, `[lo, th]` and `[th, hi]` (the lower slew, output
//!   and upper slew thresholds of the pin and edge). The piece `[lo, th]` is too coarse for
//!   the delay, and the straight line over `[th, hi]` for the slew, so the thresholds here are
//!   `{0, lo, (lo + th) / 2, th, th + (hi - th) / 3, th + 2 (hi - th) / 3, hi}`: six pieces.
//!   Against a numerical integration of the same source (design page "Waveform model") the
//!   error on the shielded test pis falls from 4.8 and 3.0 percent (four pieces) to about 1.2 and
//!   1.3 percent, and with 25 pieces it is under 0.1 percent, so the solve converges to the
//!   exact response. A threshold between two levels of the record is read by linear
//!   interpolation of the two levels.
//! - A piece takes the time `T(v_b; Ceff) - T(v_a; Ceff)` at its own capacitance, so the times
//!   of the pieces add up (the absolute time of the first threshold is read at the capacitance
//!   of the first piece). The piece from 0 starts at the time of `v = 0` found by extending the
//!   waveform at the capacitance of that piece linearly from its two first thresholds (the
//!   tables have no level at 0).
//! - The pieces are causal: the charge of a piece needs the far node at its start and its own
//!   duration. So one sweep in order solves each piece for its own capacitance, the fixed point
//!   of `C -> Q(duration at C) / dv`, by [`WAVE_STEPS`] trials, and up to [`WAVE_MAX_STEPS`] while
//!   the piece has not settled: a plain step from the total capacitance, then secant steps on
//!   `F(C) - C`; no early exit before [`WAVE_STEPS`], so the result does not depend on any earlier
//!   solve. The residual is the largest `|F(C) - C| / C` of the last trial
//!   of a piece; above [`WAVE_TOLERANCE`] the solve did not converge. (Iterating all pieces
//!   together from the total capacitance, as the paper does, takes 6 to 10 steps on the test
//!   pis; the secant takes 4 to 5.)
//! - Delay: the time of the output threshold less the reference time of the input slew, with the
//!   threshold read on the record at its absolute time at the effective capacitance of the charge
//!   into the pi from 0 to that threshold under the solved waveform (`cumulative_time`; the
//!   definition of Qian, Pullela and Pillage 1994 and Dartu, Menezes and Pileggi 1996). The
//!   chained pieces put every threshold early when the driver current still rises in time, so
//!   they serve the slew and the shape only. Slew: the time between the slew thresholds of the
//!   chained pieces over the derate. The 50 to 90 percent span scaled to
//!   the slew thresholds was measured against it on the ASAP7 CCS data and is worse (design page
//!   "Delay calculation", "Waveform model").
//! - A pi with `R = 0` or `C1 = 0` is a capacitor: every piece reads the record at the total
//!   capacitance, which is one lookup (not a fallback).
//! - After the upper slew threshold the driver is a hold resistance into the pi: the response
//!   of a two-pole load behind a resistance is that of Qian, Pullela and Pillage (IEEE TCAD
//!   13(12), 1994, sec. IV, eq. 4.6 to 4.12, pp. 1532, 1533). The anchor of the resistance is
//!   ours: `Rh = swing (1 - v_hi) / i(v_hi)`, the current of the record at the upper slew
//!   threshold at the capacitance of the last piece ([`hold_resistance`]), read only by a
//!   caller that needs the tail. The voltage of the driving point after that point is the
//!   two-pole response of the pi behind `Rh` from the state at the end of the last piece
//!   ([`Solved::tail`], closed form).
//! - The receiver is the pin capacitance of the net load, as for the other models; the paper's
//!   per-piece receiver capacitance (eq. 7) is not used.
//!
//! The lookups continue the last cell of the load axis linearly outside it (the time at a fixed
//! voltage is affine in the load, Korshak and Lee, ISQED 2001, eq. 1, p. 297), and
//! [`Solved::extrapolated`] says on which side, for the caller's note. The slew axis is continued
//! the same way ([`Solved::slew_side`]; the record is read piecewise linearly in the slew, as the
//! tables are). A slew or a load whose continuation is no waveform (times not rising with the
//! level), a slew that is not a number and an axis of one point are failures the caller turns into
//! its fallback.
//! - Slew anchor: the slew of the result is the table slew at the total load times the ratio of
//!   the waveform slew on the pi to the waveform slew on a capacitor of the total load, as the
//!   effective capacitance model scales its table slew ([`Solved::anchored_slew`]), so a
//!   capacitor gives the table slew bit for bit and the waveform adds the effect of the wire. The
//!   delay is the waveform's own.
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
use crate::delay::wave::{Extrapolated, LevelPos, WaveCell, WaveError, WaveRef};
use crate::delay::{ArcRec, PackedLib, PinThr};
use crate::types::Rf;

/// The trials of each piece. With 4 the residual of a shielded test pi is 0.8 to 1.4 thousandths,
/// with 5 it is under 6 ten-thousandths on all of them (`wave_tests.rs`; the paper reports 2.3
/// steps on average for its iteration of all pieces together, Garyfallou21 sec. V-B, p. 971).
/// Proposed, measured on the test pis only; a piece that has not settled goes on to
/// [`WAVE_MAX_STEPS`].
pub const WAVE_STEPS: u32 = 5;

/// The residual (`|F(C) - C| / C` of the last trial of a piece) above which the solve did not
/// converge. Proposed.
pub const WAVE_TOLERANCE: f64 = 1e-3;

/// The most trials of a piece. A piece that has not reached [`WAVE_TOLERANCE`] after
/// [`WAVE_STEPS`] trials goes on with secant trials up to this number; a piece that has, stops
/// at [`WAVE_STEPS`] as before. Measured on the design page "Delay calculation".
pub const WAVE_MAX_STEPS: u32 = 20;

/// The most thresholds of a solve (the fixed arrays of its stack).
const MAX_THRESHOLDS: usize = 8;

/// The thresholds of a solve: its pieces end at these.
pub const PIECES: usize = 6;
/// The index of the lower slew threshold among them.
pub const LO: usize = 0;
/// The index of the output threshold.
pub const TH: usize = 2;
/// The index of the upper slew threshold.
pub const HI: usize = PIECES - 1;

/// Why the waveform solve gave no result. The caller times the arc with the effective
/// capacitance model of DMP96 instead and counts the reason.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WaveFail {
    /// The arc has no waveform for the output edge.
    NoWave,
    /// The thresholds of the output pin are not usable for a waveform: not `0 < lo < th < hi <
    /// 1` as fractions of the swing, or a derate that is not positive.
    Thresholds,
    /// The input slew is not a number or has no axis cell to read it from, or a threshold lies
    /// outside the levels of the record, or the load has no axis cell to read it from: the levels
    /// are never extrapolated.
    Range(WaveError),
    /// The input slew lies outside the slew axis and the linear continuation of the end cell is
    /// no waveform (times not increasing with the level).
    SlewExtrapolation(WaveError),
    /// The load of a piece lies outside the load axis and the linear continuation of the last
    /// cell is no waveform (times not increasing with the level).
    Extrapolation(WaveError),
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
    /// The effective capacitance of the piece that ends at the output threshold, fF (the slew and
    /// the shape read the pieces).
    pub c_eff: f64,
    /// The cumulative effective capacitance the delay was read at, fF: the charge into the pi up
    /// to the output threshold over its voltage (the total capacitance for a capacitor).
    pub c_delay: f64,
    /// The rounds of the cumulative solve (0 for a capacitor).
    pub cum_rounds: u32,
    /// The effective capacitance of each piece, fF; the pieces end at [`Solved::frac`].
    pub c_region: [f64; PIECES],
    /// The times of the thresholds, ps on the time axis of the record.
    pub time: [f64; PIECES],
    /// The time at which the driving point leaves 0, ps on the same axis: the start of the
    /// first piece, found by extending the waveform to `v = 0`.
    pub t_zero: f64,
    /// The thresholds as fractions of the swing made; [`LO`], [`TH`] and [`HI`] are the lower
    /// slew, the output and the upper slew threshold.
    pub frac: [f64; PIECES],
    /// The lag `v1 - v` of the far node behind the driving point at the upper slew threshold,
    /// as a fraction of the swing (0 for a capacitor).
    pub lag: f64,
    /// The trials of each piece (0 for a capacitor).
    pub steps: u32,
    /// The largest `|F(C) - C| / C` of the last trial of a piece (0 for a capacitor).
    pub residual: f64,
    /// The load.
    pub pi: Pi,
    /// The slew of the waveform on a capacitor of the total load, ps: the span between the slew
    /// thresholds at one lookup, the denominator of the slew anchor.
    pub slew_cap: f64,
    /// The slew of the tables of the arc at the total load, ps: the anchor of the slew.
    pub slew_table: f64,
    /// The delay of the waveform on a capacitor of the total load, ps: the subtrahend of the delay
    /// anchor.
    pub delay_cap: f64,
    /// The delay of the tables of the arc at the total load, ps: the anchor of the delay.
    pub delay_table: f64,
    /// Whether a lookup of the solve continued the load axis below its first point.
    pub below: bool,
    /// Whether a lookup of the solve continued the load axis above its last point.
    pub above: bool,
    /// Which side of the slew axis the input slew lies on, if outside it: every lookup of the
    /// solve continued the end cell of the slew axis linearly.
    pub slew_side: Option<Extrapolated>,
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
    /// The span between the first and the last threshold on a capacitor of the total load.
    cap_span: f64,
    /// The time of the output threshold on a capacitor of the total load (`NAN` with fewer
    /// thresholds).
    cap_time: f64,
    below: bool,
    above: bool,
    /// The positions of the thresholds on the levels of the record.
    pos: [LevelPos; MAX_THRESHOLDS],
    slew_side: Option<Extrapolated>,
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

/// The capacitance of the next trial of a piece, after trial `step` at `c` with the residual `h`
/// (`F(c) - c`, `f` is `F(c)`; `c_prev` and `h_prev` belong to the trial before): the plain step
/// to `f` for the first, then the secant step. A secant step is brought back to at least the near
/// capacitance `c2`: the capacitance of a piece is never below it, and a step below it would
/// leave the load axis of the record where the fixed point does not lie. A secant step that is
/// not finite or not positive is the plain step.
fn next_trial(step: u32, c: f64, c_prev: f64, h: f64, h_prev: f64, f: f64, c2: f64) -> f64 {
    let secant = c - h * (c - c_prev) / (h - h_prev);
    if step > 0 && secant.is_finite() && secant > 0.0 {
        secant.max(c2)
    } else {
        f
    }
}

/// The failure of a lookup of the record: a load whose continuation is no waveform is
/// [`WaveFail::Extrapolation`], a slew whose continuation is none [`WaveFail::SlewExtrapolation`],
/// any other is [`WaveFail::Range`].
fn lookup_fail(e: WaveError) -> WaveFail {
    match e {
        WaveError::Extrapolated { .. } => WaveFail::Extrapolation(e),
        WaveError::SlewExtrapolated { .. } => WaveFail::SlewExtrapolation(e),
        _ => WaveFail::Range(e),
    }
}

/// Records on which side of the load axis a lookup continued it.
fn mark(side: Option<Extrapolated>, below: &mut bool, above: &mut bool) {
    match side {
        Some(Extrapolated::Below) => *below = true,
        Some(Extrapolated::Above) => *above = true,
        None => {}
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
    (steps, max_steps): (u32, u32),
) -> Result<Raw, WaveFail> {
    let n = v.len();
    debug_assert!((1..=MAX_THRESHOLDS).contains(&n));
    let range = lookup_fail;
    let (mut below, mut above) = (false, false);
    let mut note = |c: &WaveCell<'_>| mark(c.extrapolated(), &mut below, &mut above);
    let mut pos = [LevelPos { k: 0, f: 0.0 }; MAX_THRESHOLDS];
    for (p, x) in pos.iter_mut().zip(v) {
        *p = lib.wave_level(w, *x).map_err(range)?;
    }
    let pos_all = pos;
    let pos = &pos[..n];
    let ctot = pi.total();
    let cell = lib.wave_cell(w, in_slew, ctot).map_err(range)?;
    note(&cell);
    let mut raw = Raw {
        c: [ctot; MAX_THRESHOLDS],
        dur: [0.0; MAX_THRESHOLDS],
        t0: cell.time_at(pos[0]).map_err(range)?,
        lag: 0.0,
        steps: 0,
        residual: 0.0,
        capacitive: !(pi.r > 0.0 && pi.c1 > 0.0),
        cap_span: 0.0,
        cap_time: f64::NAN,
        below: false,
        above: false,
        pos: pos_all,
        slew_side: cell.slew_extrapolated(),
    };
    for r in 0..n {
        raw.dur[r] = piece(lib, w, &cell, pos, v, r).map_err(range)?;
    }
    raw.cap_span = raw.dur[1..n].iter().sum::<f64>();
    if n > TH {
        raw.cap_time = raw.time(TH);
    }
    if raw.capacitive {
        (raw.below, raw.above) = (below, above);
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
    // `steps` trials, and goes on up to `max_steps` while its residual is above the tolerance.
    let mut d = 0.0;
    let mut v_a = 0.0;
    let mut steps_used = 0;
    for r in 0..n {
        let dv = v[r] - v_a;
        let trial = |c: f64| -> Result<(f64, f64, f64, Option<Extrapolated>), WaveFail> {
            let cell = lib.wave_cell(w, in_slew, c).map_err(range)?;
            let dur = piece(lib, w, &cell, pos, v, r).map_err(range)?;
            if !(dur.is_finite() && dur > 0.0) {
                return Err(not_converged);
            }
            let t0 = cell.time_at(pos[0]).map_err(range)?;
            Ok((advance(pi, dv, dur, d).0 / dv, dur, t0, cell.extrapolated()))
        };
        let (mut c, mut c_prev, mut h_prev) = (ctot, f64::NAN, f64::NAN);
        let mut used = 0;
        let (mut dur, mut t0, mut h) = (0.0, 0.0, f64::NAN);
        for step in 0..max_steps {
            let f;
            let side;
            (f, dur, t0, side) = trial(c)?;
            mark(side, &mut below, &mut above);
            h = f - c;
            if !h.is_finite() {
                return Err(not_converged);
            }
            let next = next_trial(step, c, c_prev, h, h_prev, f, pi.c2);
            if !(next.is_finite() && next > 0.0) {
                return Err(not_converged);
            }
            (c_prev, h_prev) = (c, h);
            used = step + 1;
            if used >= steps && (h / c).abs() <= WAVE_TOLERANCE {
                break;
            }
            if used < max_steps {
                c = next;
            }
        }
        steps_used = steps_used.max(used);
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
    raw.steps = steps_used;
    (raw.below, raw.above) = (below, above);
    Ok(raw)
}

/// The limits of [`solve`].
const LIMITS: Limits = Limits {
    steps: WAVE_STEPS,
    max_steps: WAVE_MAX_STEPS,
    rounds: CUM_ROUNDS,
};

/// The most rounds of the cumulative solve. Measured on the design page "Delay calculation".
pub const CUM_ROUNDS: u32 = 100;

/// The result of [`cumulative_time`].
struct Cum {
    /// The time of the last threshold, ps on the time axis of the record.
    time: f64,
    /// The capacitance it was read at, fF.
    c: f64,
    /// The largest `|G(C) - C| / C` of the last round.
    residual: f64,
    /// The rounds made.
    rounds: u32,
    /// Whether a lookup of the last round continued the load axis below and above.
    below: bool,
    above: bool,
}

/// The time of the last of the thresholds `v` (fractions of the swing, at least two) read on the
/// record at its absolute time, at the effective capacitance of the charge into the pi from 0 to
/// that threshold under the solved waveform (Qian, Pullela and Pillage 1994, Dartu, Menezes and
/// Pileggi 1996: `Ceff` is the capacitor that takes the same charge to the same voltage in the
/// same time). The time of each threshold is the record at its own cumulative capacitance and the
/// waveform is the line through those times from the time of `v = 0` (the two first thresholds
/// extended). The capacitances are the fixed point of `C -> G(C)`, the charge over the voltage
/// of each threshold for the times read at `C`: a plain step from the total capacitance, and half
/// steps once a round has not cut the residual `|G(C) - C| / C` to 0.7 of the one before. The
/// result is the times read at the capacitances whose residual is at most [`WAVE_TOLERANCE`]
/// (the tolerance of the pieces); after `rounds` rounds without it the solve did not converge.
fn cumulative_time(
    lib: &PackedLib,
    w: &WaveRef,
    in_slew: f64,
    pi: Pi,
    v: &[f64],
    pos: &[LevelPos],
    rounds: u32,
) -> Result<Cum, WaveFail> {
    let n = v.len();
    debug_assert!((2..=MAX_THRESHOLDS).contains(&n));
    let bad = WaveFail::NoConverge { residual: f64::NAN };
    let mut c = [pi.total(); MAX_THRESHOLDS];
    let mut residual = f64::NAN;
    let mut previous = f64::INFINITY;
    let mut relax = 1.0;
    for round in 1..=rounds {
        let (mut below, mut above) = (false, false);
        let mut t = [0.0; MAX_THRESHOLDS];
        let mut slope = 0.0;
        for k in 0..n {
            let cell = lib.wave_cell(w, in_slew, c[k]).map_err(lookup_fail)?;
            match cell.extrapolated() {
                Some(Extrapolated::Below) => below = true,
                Some(Extrapolated::Above) => above = true,
                None => {}
            }
            t[k] = cell.time_at(pos[k]).map_err(lookup_fail)?;
            if k == 0 {
                slope = (cell.time_at(pos[1]).map_err(lookup_fail)? - t[0]) / (v[1] - v[0]);
            }
        }
        let (mut d, mut v_a, mut t_a, mut q) = (0.0, 0.0, t[0] - v[0] * slope, 0.0);
        let mut g = [0.0; MAX_THRESHOLDS];
        residual = 0.0;
        for k in 0..n {
            let (dq, d_end) = advance(pi, v[k] - v_a, (t[k] - t_a).max(1e-9), d);
            q += dq;
            g[k] = q / v[k];
            residual = residual.max(((g[k] - c[k]) / c[k]).abs());
            (d, v_a, t_a) = (d_end, v[k], t[k]);
        }
        if !(residual.is_finite() && g[..n].iter().all(|x| x.is_finite() && *x > 0.0)) {
            return Err(bad);
        }
        if residual <= WAVE_TOLERANCE {
            return Ok(Cum {
                time: t[n - 1],
                c: c[n - 1],
                residual,
                rounds: round,
                below,
                above,
            });
        }
        if residual > 0.7 * previous {
            relax = 0.5;
        }
        previous = residual;
        for k in 0..n {
            c[k] += relax * (g[k] - c[k]);
        }
    }
    Err(WaveFail::NoConverge { residual })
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
    solve_with(lib, arc, thr, out, in_slew, pi, LIMITS)
}

/// [`solve`] with the number of trials of each piece given, and no more than that.
#[cfg(test)]
pub(crate) fn solve_steps(
    lib: &PackedLib,
    arc: &ArcRec,
    thr: &PinThr,
    out: Rf,
    in_slew: f64,
    pi: Pi,
    steps: u32,
) -> Result<Solved, WaveFail> {
    solve_with(
        lib,
        arc,
        thr,
        out,
        in_slew,
        pi,
        Limits {
            steps,
            max_steps: steps,
            rounds: CUM_ROUNDS,
        },
    )
}

/// The limits of a solve: the trials of each piece (`steps`, and up to `max_steps` while the
/// piece has not settled) and the rounds of the cumulative solve.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// The trials every piece makes.
    pub steps: u32,
    /// The most trials of a piece that has not settled after `steps`.
    pub max_steps: u32,
    /// The most rounds of the cumulative solve.
    pub rounds: u32,
}

/// [`solve`] with the limits given (the measurements of the residual use it).
///
/// # Errors
/// As [`solve`].
pub fn solve_with(
    lib: &PackedLib,
    arc: &ArcRec,
    thr: &PinThr,
    out: Rf,
    in_slew: f64,
    pi: Pi,
    Limits {
        steps,
        max_steps,
        rounds,
    }: Limits,
) -> Result<Solved, WaveFail> {
    let w = arc.wave[out.idx()].as_ref().ok_or(WaveFail::NoWave)?;
    let fr = progress(thr, out);
    if !(fr.lo > 0.0 && fr.lo < fr.out && fr.out < fr.hi && fr.hi < 1.0 && thr.derate > 0.0) {
        return Err(WaveFail::Thresholds);
    }
    let third = (fr.hi - fr.out) / 3.0;
    let frac = [
        fr.lo,
        f64::midpoint(fr.lo, fr.out),
        fr.out,
        fr.out + third,
        fr.out + 2.0 * third,
        fr.hi,
    ];
    let mut raw = solve_raw(lib, w, in_slew, pi, &frac, (steps, max_steps.max(steps)))?;
    if raw.residual > WAVE_TOLERANCE {
        return Err(WaveFail::NoConverge {
            residual: raw.residual,
        });
    }
    let reference = lib.reference_at(w, in_slew).map_err(WaveFail::Range)?;
    let table = crate::delay::calc(crate::delay::DelayMode::Correlate)
        .arc(lib, arc, in_slew, pi.total(), out)
        .ok_or(WaveFail::NoWave)?;
    let time: [f64; PIECES] = std::array::from_fn(|r| raw.time(r));
    // The delay is the output threshold at its cumulative effective capacitance; a capacitor is
    // the lookup at the total load.
    let (time_out, c_delay, cum_rounds) = if raw.capacitive {
        (time[TH], pi.total(), 0)
    } else {
        let cum = cumulative_time(lib, w, in_slew, pi, &frac[..=TH], &raw.pos[..=TH], rounds)?;
        raw.below |= cum.below;
        raw.above |= cum.above;
        raw.residual = raw.residual.max(cum.residual);
        (cum.time, cum.c, cum.rounds)
    };
    let c_region: [f64; PIECES] = std::array::from_fn(|r| raw.c[r]);
    let solved = Solved {
        delay: time_out - reference,
        slew: (time[HI] - time[LO]) / thr.derate,
        case: if raw.capacitive {
            Case::Capacitive
        } else {
            Case::Pi
        },
        c_eff: c_region[TH],
        c_delay,
        cum_rounds,
        c_region,
        time,
        t_zero: raw.t0 - raw.dur[0],
        frac,
        lag: raw.lag,
        steps: raw.steps,
        residual: raw.residual,
        pi,
        slew_cap: raw.cap_span / thr.derate,
        slew_table: table.slew,
        delay_cap: raw.cap_time - reference,
        delay_table: table.delay,
        below: raw.below,
        above: raw.above,
        slew_side: raw.slew_side,
    };
    let anchored = solved.anchored_slew();
    if solved.delay.is_finite()
        && solved.anchored_delay().is_finite()
        && solved.slew.is_finite()
        && solved.slew >= 0.0
        && anchored.is_finite()
        && anchored >= 0.0
    {
        Ok(solved)
    } else {
        Err(WaveFail::NoConverge { residual: f64::NAN })
    }
}

/// The hold resistance after the upper slew threshold of a solve, kOhm: the rail distance
/// `swing (1 - v_hi)` over the current of the record at the upper slew threshold at the
/// capacitance of the last piece. `None` when the record has no current of the sign of its axes
/// there (a continuation of the slew or the load axis that takes the current through zero is none)
/// or the lookup fails. The anchor is ours (see the module notes); the solve does not
/// read it, a caller that needs [`Solved::tail`] does.
#[must_use]
pub fn hold_resistance(
    lib: &PackedLib,
    arc: &ArcRec,
    out: Rf,
    in_slew: f64,
    solved: &Solved,
) -> Option<f64> {
    let w = arc.wave[out.idx()].as_ref()?;
    let cell = lib.wave_cell(w, in_slew, solved.c_region[HI]).ok()?;
    let pos = lib.wave_level(w, solved.frac[HI]).ok()?;
    let i = cell.current_at(pos).ok()?;
    // A continuation of the slew or the load axis must keep the sign of the current at the end of
    // the axes: a current that the line takes through zero is no current of the driver. The sign
    // of the record (negative for a falling CCS output) is that of the nearest point on the axes.
    let clamp = |axis: &[f64], x: f64| x.clamp(axis[0], axis[axis.len() - 1]);
    let near = lib
        .wave_cell(
            w,
            clamp(lib.wave_slews(w), in_slew),
            clamp(lib.wave_loads(w), solved.c_region[HI]),
        )
        .ok()?
        .current_at(pos)
        .ok()?;
    if i * near <= 0.0 || !(i * near).is_finite() {
        return None;
    }
    let rh = w.swing * (1.0 - solved.frac[HI]) / i.abs();
    (rh.is_finite() && rh > 0.0).then_some(rh)
}

impl Solved {
    /// The result as the output of the effective capacitance model, for the one place that
    /// reads either.
    #[must_use]
    pub fn as_ceff(&self) -> CeffOut {
        CeffOut {
            c_eff: self.c_eff,
            drv_delay: self.anchored_delay(),
            drv_slew: self.anchored_slew(),
            case: self.case,
            fallback: None,
            slew_fallback: None,
            steps: self.steps,
            residual: self.residual,
            clamped: false,
            gain_clamped: false,
        }
    }

    /// The delay of the driver anchored to the tables: the table delay at the total load plus what
    /// the pi adds to the waveform delay over a capacitor of that load ([`Solved::delay_cap`]).
    /// Additive, since a delay has an intercept. A capacitor is the table delay bit for bit.
    #[must_use]
    pub fn anchored_delay(&self) -> f64 {
        self.delay_table + (self.delay - self.delay_cap)
    }

    /// The slew of the driver anchored to the tables: the table slew at the total load times the
    /// ratio of [`Solved::slew`] to the slew of the waveform on a capacitor of the total load
    /// ([`Solved::slew_cap`]). A capacitor is the table slew bit for bit.
    #[must_use]
    pub fn anchored_slew(&self) -> f64 {
        self.slew_table * (self.slew / self.slew_cap)
    }

    /// Which side of the load axis a lookup of the solve continued, if any: below the first
    /// point when both sides were.
    #[must_use]
    pub fn extrapolated(&self) -> Option<Extrapolated> {
        if self.below {
            Some(Extrapolated::Below)
        } else if self.above {
            Some(Extrapolated::Above)
        } else {
            None
        }
    }

    /// The voltage of the driving point `u` ps after the upper slew threshold, as a fraction of
    /// the swing: the driver is the hold resistance `hold` ([`hold_resistance`]) towards the
    /// rail, the load is the pi, the state is that of the end of the last piece. `None` when
    /// `hold` is not positive and finite. See [`Solved::tail_terms`] for the circuit.
    #[must_use]
    pub fn tail(&self, hold: f64, u: f64) -> Option<f64> {
        if u < 0.0 {
            return None;
        }
        let t = self.tail_terms(hold)?;
        let y: f64 = (0..t.n).map(|k| t.a[k] * exp_neg(-t.p[k] * u)).sum();
        Some(1.0 - y)
    }

    /// The distance of the driving point from the rail after the upper slew threshold as a sum
    /// of exponentials, `1 - v(u) = sum a[k] e^{-p[k] u}` for `u >= 0` ps after it: the driver is
    /// the hold resistance `hold` ([`hold_resistance`]) towards the rail, the load is the pi, the
    /// state is that of the end of the last piece. `None` when `hold` is not positive and finite.
    ///
    /// The circuit is `Rh - C2 - R - C1`; with `y = 1 - v` at the two nodes, `y' = -A y` for
    /// `A = [[(1/Rh + 1/R)/C2, -1/(R C2)], [-1/(R C1), 1/(R C1)]]`, whose two poles are real.
    /// With `a = tr(A)/2` and `b^2 = a^2 - det(A)` the response is
    /// `e^{-a u} (cosh(b u) y0 - sinh(b u)/b (A - a) y0)`, which is the two exponentials
    /// `e^{-(a - b) u}` and `e^{-(a + b) u}` with the coefficients below. Two poles that meet
    /// (`b` under a millionth of `a`) are moved apart by that, as `ceff::Response`
    /// does. With no near capacitance the driving point jumps to the divider of `Rh` and `R` on
    /// the far node, and with no far one it is a capacitor: one exponential.
    #[must_use]
    pub fn tail_terms(&self, hold: f64) -> Option<Tail> {
        let (rh, pi) = (hold, self.pi);
        if !(rh.is_finite() && rh > 0.0) {
            return None;
        }
        let v_hi = self.frac[HI];
        if self.case == Case::Capacitive {
            return Some(Tail::one((1.0 - v_hi, 1.0 / (rh * pi.total()))));
        }
        let y1_0 = 1.0 - (v_hi + self.lag);
        if pi.c2 <= 0.0 {
            return Some(Tail::one((
                rh / (rh + pi.r) * y1_0,
                1.0 / ((rh + pi.r) * pi.c1),
            )));
        }
        let y0 = [1.0 - v_hi, y1_0];
        let m = [
            [(1.0 / rh + 1.0 / pi.r) / pi.c2, -1.0 / (pi.r * pi.c2)],
            [-1.0 / (pi.r * pi.c1), 1.0 / (pi.r * pi.c1)],
        ];
        let a = f64::midpoint(m[0][0], m[1][1]);
        let det = m[0][0] * m[1][1] - m[0][1] * m[1][0];
        let b = (a * a - det).max(0.0).sqrt().max(1e-6 * a);
        let g = (m[0][0] - a) * y0[0] + m[0][1] * y0[1];
        let t = Tail {
            n: 2,
            a: [0.5 * y0[0] - 0.5 * g / b, 0.5 * y0[0] + 0.5 * g / b],
            p: [a - b, a + b],
        };
        t.a.iter().chain(&t.p).all(|x| x.is_finite()).then_some(t)
    }
}

/// The distance of the driving point from the rail after the upper slew threshold:
/// `1 - v(u) = sum a[k] e^{-p[k] u}` over the first `n` terms (`p` in 1/ps, `u` in ps after the
/// threshold). See [`Solved::tail_terms`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tail {
    /// The number of terms, 1 or 2.
    pub n: usize,
    /// The coefficients, as fractions of the swing.
    pub a: [f64; 2],
    /// The rates, 1/ps.
    pub p: [f64; 2],
}

impl Tail {
    fn one((a, p): (f64, f64)) -> Tail {
        Tail {
            n: 1,
            a: [a, 0.0],
            p: [p, 0.0],
        }
    }
}

#[cfg(test)]
#[path = "wave_tests.rs"]
pub(super) mod tests;
