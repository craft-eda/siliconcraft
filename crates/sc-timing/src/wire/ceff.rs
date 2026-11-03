//! The effective capacitance a driver sees through a pi model.
//!
//! The method is that of Dartu, Menezes and Pileggi (IEEE TCAD 15(5), 1996, pp. 544 to 553,
//! "DMP96"): the gate is a Thevenin source, a saturated ramp with start `t0` and duration `dt`
//! behind a resistor `Rd` (Fig. 3, p. 546; Fig. 6, p. 547). For a pi load the three unknowns
//! `t0`, `dt` and `Ceff` solve eq. (12), p. 548: the average current into the pi over the ramp
//! equals the average current into `Ceff` (eq. 13 and 14, p. 548), and the response of the model
//! on `Ceff` crosses the 50 percent and the 20 percent points of the gate table at `Ceff`
//! (eq. 10 and 11, p. 547). The root lies in `(C2, C1 + C2)` and is approached from above
//! (Fig. 10, p. 549).
//!
//! What is ours:
//! - The tables give a delay to the output threshold and a slew between the slew thresholds,
//!   not the 20 and 50 percent times of eq. (6). The waveform of the gate is taken as linear
//!   through the thresholds, so the time at the lower slew threshold is
//!   `delay - (p_th - p_l) / (p_h - p_l) * m`, with `p` the thresholds as the fraction of the
//!   swing already made (a falling edge uses `1 - p`) and `m = slew * derate` the time the
//!   waveform takes between the slew thresholds. With the usual 20, 50 and 80 percent and a
//!   derate of 1 this is the 20 percent point of eq. (11).
//! - `Rd` is eq. (22), p. 549, of Section IV-B, which makes it a function of the load: it is
//!   the exponential tail of the table at the total load of the net, with the upper slew
//!   threshold in place of the 90 percent point. It is fixed during the solve.
//! - The three unknowns are solved as a nested problem. For a given `Ceff` the ramp (`t0`,
//!   `dt`) is the root of eq. (11), found by a fixed number of Newton steps from the guess of
//!   eq. (17); then eq. (12) first line is a function of `Ceff` alone. That function is solved
//!   on the bracket `[C2, C1 + C2]` by a safeguarded iteration: a secant step is taken when it
//!   stays inside the bracket and reduces the residual, a bisection step otherwise, and the
//!   bracket shrinks by the sign of the residual. Exactly `iters` steps run, with no early
//!   exit, so the result does not depend on any earlier solve. The start is the total
//!   capacitance (eq. 16).
//! - After the steps the residual is checked against a tolerance. A solve that has no sign
//!   change on the bracket, or whose residual is above the tolerance, is reported as not
//!   converged (`TIM0409`), with the best iterate as the result.
//! - The average pi current of eq. (13) is derived from the same circuit (`Rd`, `C2`, `R`,
//!   `C1`) by partial fractions; it equals eq. (14) when `R` goes to 0 (tested).
//! - The delay and slew of the gate are the table values at the final `Ceff`: eq. (12) makes the
//!   model waveform match the table at `Ceff`.
//!
//! DMP96 solves eq. (12) for a pi load only. The other two cases are the degenerate pi of that
//! equation and are chosen by the thresholds of `OpenSTA`'s behaviour: the load is a single
//! capacitor, so eq. (12) holds at `Ceff = C1 + C2`, when the driver resistance is not
//! positive, `R < 1e-3 Rd`, `C1 = 0` or `C1 < 1e-3 C2` (capacitive); when `C2 < 1e-3 C1` the
//! circuit has one pole, `C1` behind `Rd + R`, and the same solve runs with the one-pole
//! current (single pole); otherwise the full pi.

use super::Fallback;
use super::pi::Pi;
use crate::delay::{ArcOut, ArcRec, DelayCalc, PackedLib, PinThr};
use crate::types::Rf;

/// Which of the three cases a driver is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Case {
    /// The driver sees the total capacitance.
    Capacitive,
    /// The near capacitance is negligible: one pole, `Ceff` is solved.
    SinglePole,
    /// The full pi model: `Ceff` is solved.
    Pi,
}

/// The result of the driver model.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CeffOut {
    /// The effective capacitance in fF.
    pub c_eff: f64,
    /// The delay of the driver in ps: the table at `c_eff`.
    pub drv_delay: f64,
    /// The slew of the driver in ps: the table at `c_eff`.
    pub drv_slew: f64,
    /// The case.
    pub case: Case,
    /// Why the result is not a solve: the total capacitance stands in ([`Fallback::Ceff`],
    /// [`Fallback::CeffNoTable`], or [`Fallback::CeffNoConverge`] for an inner solve that did
    /// not converge) or the best iterate did not converge ([`Fallback::CeffNoConverge`]).
    pub fallback: Option<Fallback>,
    /// The outer steps run.
    pub steps: u32,
    /// The residual of eq. (12) first line at `c_eff`, in fF. 0 for the capacitive case.
    pub residual: f64,
    /// The table evaluation at `c_eff` lay outside the fit range (estimate mode); count it for
    /// `TIM0303`.
    pub clamped: bool,
    /// Part of `clamped`: the gain lay above the range.
    pub gain_clamped: bool,
}

/// The tolerance on the residual of eq. (12) first line, as a fraction of the total
/// capacitance. The residual is a charge in fF; this is a tenth of a percent of the load.
/// Proposed, not measured. (DMP96 p. 548 gives 0.1 percent for its Newton iterate, a different
/// quantity.)
const TOLERANCE: f64 = 1e-3;

/// A residual below this fraction of the total capacitance is a root: the inner solve of the
/// ramp is not more exact than that. Proposed, not measured.
const SETTLED: f64 = 1e-9;

/// Newton steps of the inner solve of the ramp for a given `Ceff`. Proposed, not measured.
const INNER_STEPS: u32 = 12;

/// The bound on the residual of eq. (11) (fractions of the swing) after the inner solve; above
/// it the inner solve did not converge. Proposed, not measured.
const INNER_TOLERANCE: f64 = 1e-6;

/// Why the residual of eq. (12) could not be evaluated at a trial load.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Failure {
    /// The table has no value at the load (`TIM0410`).
    NoTable,
    /// A value is not finite, or the Jacobian of the inner solve is singular (`TIM0406`).
    NotFinite,
    /// The inner solve of the ramp ended above its bound (`TIM0409`).
    Inner,
}

/// The thresholds of one pin and edge as fractions of the swing already made. A falling edge
/// counts from the high rail, so its fractions are `1 - p`.
#[derive(Clone, Copy, Debug)]
pub(super) struct Frac {
    /// The lower slew threshold.
    pub lo: f64,
    /// The output threshold.
    pub out: f64,
    /// The upper slew threshold.
    pub hi: f64,
    /// The input threshold.
    pub inp: f64,
}

pub(super) fn progress(thr: &PinThr, edge: Rf) -> Frac {
    let i = edge.idx();
    let (lo, out, hi, inp) = (
        thr.slew_lower[i] / 100.0,
        thr.output[i] / 100.0,
        thr.slew_upper[i] / 100.0,
        thr.input[i] / 100.0,
    );
    match edge {
        Rf::Rise => Frac { lo, out, hi, inp },
        Rf::Fall => Frac {
            lo: 1.0 - hi,
            out: 1.0 - out,
            hi: 1.0 - lo,
            inp: 1.0 - inp,
        },
    }
}

/// What the solve needs to know about the driver and its load.
struct Model {
    pi: Pi,
    rd: f64,
    single: bool,
    fr: Frac,
    derate: f64,
    inner_steps: u32,
}

impl Model {
    /// The time of the lower threshold, the time of the output threshold and the duration of
    /// the whole swing of the table waveform `t`.
    fn times(&self, t: ArcOut) -> (f64, f64, f64) {
        let f = &self.fr;
        let measured = t.slew * self.derate;
        (
            t.delay - (f.out - f.lo) / (f.hi - f.lo) * measured,
            t.delay,
            measured / (f.hi - f.lo),
        )
    }

    /// The duration `dt` of the ramp for the effective capacitance `ce` whose table values
    /// are `tab`: the root of eq. (11), from the guess of eq. (17).
    fn ramp_dt(&self, ce: f64, tab: ArcOut) -> Result<f64, Failure> {
        let (t_lo, t_th, dt0) = self.times(tab);
        if dt0.is_nan() || dt0 <= 0.0 {
            return Err(Failure::NotFinite);
        }
        let tau = self.rd * ce;
        let f = &self.fr;
        let mut x = [t_th - tau * (1.0 / (1.0 - f.out)).ln() - f.out * dt0, dt0];
        let resid = |x: &[f64; 2]| {
            [
                ramp_response(t_th, x[0], x[1], tau) - f.out,
                ramp_response(t_lo, x[0], x[1], tau) - f.lo,
            ]
        };
        for _ in 0..self.inner_steps {
            let r0 = resid(&x);
            let mut j = [[0.0; 2]; 2];
            for k in 0..2 {
                let h = 1e-6 * x[k].abs().max(dt0);
                let mut xp = x;
                xp[k] += h;
                let rp = resid(&xp);
                for i in 0..2 {
                    j[i][k] = (rp[i] - r0[i]) / h;
                }
            }
            let d = solve(j, r0).ok_or(Failure::NotFinite)?;
            x[0] -= d[0];
            x[1] = (x[1] - d[1]).max(1e-3 * dt0);
        }
        let r = resid(&x);
        if !(x[1].is_finite() && x[0].is_finite() && r.iter().all(|v| v.is_finite())) {
            return Err(Failure::NotFinite);
        }
        if r.iter().any(|v| v.abs() > INNER_TOLERANCE) {
            return Err(Failure::Inner);
        }
        Ok(x[1])
    }

    /// The residual of eq. (12) first line at `ce`, in fF: the charge into the pi minus the
    /// charge into `ce`, over the ramp.
    fn g(&self, ce: f64, tab: ArcOut) -> Result<f64, Failure> {
        let dt = self.ramp_dt(ce, tab)?;
        let into_pi = if self.single {
            single_pole_charge(self.pi, self.rd, dt)
        } else {
            pi_charge(self.pi, self.rd, dt).ok_or(Failure::NotFinite)?
        };
        let g = into_pi - ceff_charge(ce, self.rd * ce, dt);
        if g.is_finite() {
            Ok(g)
        } else {
            Err(Failure::NotFinite)
        }
    }
}

/// The driver model for arc `arc` of `lib`, output edge `out`, input slew `in_slew`, load `pi`,
/// with `iters` outer steps. `thr` are the thresholds of the output pin.
///
/// `None` when the arc has no model for `out` at the total load.
#[must_use]
#[allow(
    clippy::too_many_arguments,
    reason = "the arc, its library and pin thresholds, the edge, the input slew, the load, the calculator and the step count are all inputs"
)]
pub fn ceff(
    lib: &PackedLib,
    arc: &ArcRec,
    thr: &PinThr,
    out: Rf,
    in_slew: f64,
    pi: Pi,
    calc: &dyn DelayCalc,
    iters: u32,
) -> Option<CeffOut> {
    ceff_with(lib, arc, thr, out, in_slew, pi, calc, iters, INNER_STEPS)
}

/// [`ceff`] with the number of Newton steps of the inner solve of the ramp given.
#[allow(
    clippy::too_many_arguments,
    reason = "the inputs of `ceff` and the inner step count"
)]
fn ceff_with(
    lib: &PackedLib,
    arc: &ArcRec,
    thr: &PinThr,
    out: Rf,
    in_slew: f64,
    pi: Pi,
    calc: &dyn DelayCalc,
    iters: u32,
    inner_steps: u32,
) -> Option<CeffOut> {
    let table = |c: f64| calc.arc(lib, arc, in_slew, c, out);
    let ctot = pi.total();
    let at_total = table(ctot)?;
    let result = |c: f64, t: ArcOut, case, fallback, steps, residual| CeffOut {
        c_eff: c,
        drv_delay: t.delay,
        drv_slew: t.slew,
        case,
        fallback,
        steps,
        residual,
        clamped: t.clamped,
        gain_clamped: t.gain_clamped,
    };
    let fr = progress(thr, out);
    let rd = driver_resistance(at_total, ctot, &fr, thr.derate);
    if rd.is_nan()
        || rd <= 0.0
        || pi.r.is_nan()
        || pi.r <= 0.0
        || pi.r < 1e-3 * rd
        || pi.c1 <= 0.0
        || pi.c1 < 1e-3 * pi.c2
    {
        return Some(result(ctot, at_total, Case::Capacitive, None, 0, 0.0));
    }
    let single = pi.c2 < 1e-3 * pi.c1;
    let case = if single { Case::SinglePole } else { Case::Pi };
    let model = Model {
        pi,
        rd,
        single,
        fr,
        derate: thr.derate,
        inner_steps,
    };
    let g = |ce: f64| model.g(ce, table(ce).ok_or(Failure::NoTable)?);
    let fell_back = |why: Fallback, steps| result(ctot, at_total, case, Some(why), steps, f64::NAN);
    let why = |f: Failure| match f {
        Failure::NoTable => Fallback::CeffNoTable,
        Failure::NotFinite => Fallback::Ceff,
        Failure::Inner => Fallback::CeffNoConverge,
    };
    let (lo0, hi0) = (pi.c2, ctot);
    let (g_lo, g_hi) = match (g(lo0), g(hi0)) {
        (Ok(a), Ok(b)) => (a, b),
        (Err(f), _) | (_, Err(f)) => return Some(fell_back(why(f), 0)),
    };
    let tol = TOLERANCE * ctot;
    let (c, res, steps) = match find_root(&g, (lo0, g_lo), (hi0, g_hi), iters, ctot) {
        Ok(v) => v,
        Err(f) => return Some(fell_back(why(f), iters)),
    };
    let Some(t) = table(c) else {
        return Some(fell_back(Fallback::CeffNoTable, steps));
    };
    let fb = (res.abs() > tol).then_some(Fallback::CeffNoConverge);
    Some(result(c, t, case, fb, steps, res))
}

/// The root of `g` on the bracket `[lo0, hi0]` whose end values are given, by a safeguarded
/// secant iteration from the upper end, and the best iterate (the smallest residual, the
/// earlier one on a tie), its residual and the step count. `scale` sets what a
/// residual that needs no further step is (`SETTLED * scale`).
///
/// With no sign change on the bracket there is no root to find: the end with the smaller
/// residual is returned after 0 steps. Otherwise exactly `iters` steps run: a secant step is
/// taken if it stays inside the bracket and reduces the residual, a bisection step otherwise,
/// and the bracket shrinks by the sign of the residual. `Err` when `g` fails at a trial point.
fn find_root(
    g: &dyn Fn(f64) -> Result<f64, Failure>,
    (lo0, g_lo): (f64, f64),
    (hi0, g_hi): (f64, f64),
    iters: u32,
    scale: f64,
) -> Result<(f64, f64, u32), Failure> {
    if g_lo.signum() == g_hi.signum() && g_lo != 0.0 && g_hi != 0.0 {
        return Ok(if g_lo.abs() < g_hi.abs() {
            (lo0, g_lo, 0)
        } else {
            (hi0, g_hi, 0)
        });
    }
    let (mut lo, mut hi, mut g_l) = (lo0, hi0, g_lo);
    let (mut x, mut gx) = (hi0, g_hi);
    let (mut xp, mut gp) = (lo0, g_lo);
    let (mut best, mut g_best) = (hi0, g_hi);
    for _ in 0..iters {
        if gx.abs() <= SETTLED * scale {
            // At the root to the precision of the inner solve: the step is a no-op, and a
            // bisection step would only move the iterate away from it.
            continue;
        }
        let slope = if (x - xp).abs() > 0.0 {
            (gx - gp) / (x - xp)
        } else {
            (g_hi - g_lo) / (hi0 - lo0)
        };
        let mut next = x - gx / slope;
        let mut gn = None;
        if next > lo && next < hi {
            gn = Some(g(next)?).filter(|v| v.abs() < gx.abs());
        }
        let gn = if let Some(v) = gn {
            v
        } else {
            next = f64::midpoint(lo, hi);
            g(next)?
        };
        if gn == 0.0 || gn.signum() != g_l.signum() {
            hi = next;
        } else {
            lo = next;
            g_l = gn;
        }
        (xp, gp) = (x, gx);
        (x, gx) = (next, gn);
        if gx.abs() < g_best.abs() {
            (best, g_best) = (x, gx);
        }
    }
    Ok((best, g_best, iters))
}

/// `Rd` from the exponential tail of the table, eq. (22): the time from the output threshold
/// to the upper slew threshold over `C ln((1 - p_th)/(1 - p_h))`.
fn driver_resistance(t: ArcOut, c: f64, f: &Frac, derate: f64) -> f64 {
    let tail = (f.hi - f.out) / (f.hi - f.lo) * t.slew * derate;
    tail / (c * ((1.0 - f.out) / (1.0 - f.hi)).ln())
}

/// The response of a saturated ramp (start `t0`, duration `dt`, swing 1) through `Rd` into a
/// capacitor, `tau = Rd C`, at time `t`: eq. (8) to (10) with the swing normalised to 1.
fn ramp_response(t: f64, t0: f64, dt: f64, tau: f64) -> f64 {
    let single = |t: f64| {
        let u = t - t0;
        if u < 0.0 {
            0.0
        } else {
            u / dt - tau / dt * (1.0 - (-u / tau).exp())
        }
    };
    single(t) - if t - t0 >= dt { single(t - dt) } else { 0.0 }
}

/// The charge into `Rd` and the pi load over a ramp of swing 1 and duration `dt`: the average
/// current of eq. (13) times `dt` (the factor `1/dt` of eq. 13 and 14 is common to both sides
/// and left out). From the circuit `Rd - C2 - R - C1`:
/// `I(s) = (C + s R C1 C2) / (s (1 + a s + b s^2)) / dt` with `C = C1 + C2`,
/// `a = R C1 + Rd C`, `b = Rd R C1 C2`; the two poles `-q1`, `-q2` are real.
fn pi_charge(pi: Pi, rd: f64, dt: f64) -> Option<f64> {
    let (c, a, b) = (
        pi.total(),
        pi.r * pi.c1 + rd * pi.total(),
        rd * pi.r * pi.c1 * pi.c2,
    );
    let disc = a * a - 4.0 * b;
    if disc < 0.0 || !disc.is_finite() || b <= 0.0 {
        return None;
    }
    let sq = disc.sqrt();
    let q1 = 2.0 / (a + sq);
    let q2 = (a + sq) / (2.0 * b);
    if (q1 - q2).abs() <= 1e-12 * q1 {
        return None;
    }
    let z = pi.r * pi.c1 * pi.c2;
    let k1 = (c - q1 * z) / (-q1 * b * (q2 - q1));
    let k2 = (c - q2 * z) / (-q2 * b * (q1 - q2));
    let avg = |k: f64, q: f64| k * (1.0 - (-q * dt).exp()) / (q * dt);
    Some(c + avg(k1, q1) + avg(k2, q2))
}

/// The same charge for the one-pole circuit `C1` behind `Rd + R` (`C2` negligible).
fn single_pole_charge(pi: Pi, rd: f64, dt: f64) -> f64 {
    let tau = (rd + pi.r) * pi.c1;
    ceff_charge(pi.c1, tau, dt)
}

/// The same charge for the capacitor `ce` behind `Rd` (`tau = Rd ce`): eq. (14).
fn ceff_charge(ce: f64, tau: f64, dt: f64) -> f64 {
    ce * (1.0 - tau / dt * (1.0 - (-dt / tau).exp()))
}

/// Solves `j x = f` by Gaussian elimination with partial pivoting.
fn solve<const N: usize>(mut j: [[f64; N]; N], mut f: [f64; N]) -> Option<[f64; N]> {
    for col in 0..N {
        let mut piv = col;
        for row in col + 1..N {
            if j[row][col].abs() > j[piv][col].abs() {
                piv = row;
            }
        }
        if j[piv][col].is_nan() || j[piv][col].abs() <= 1e-300 || !j[piv][col].is_finite() {
            return None;
        }
        j.swap(col, piv);
        f.swap(col, piv);
        for row in col + 1..N {
            let m = j[row][col] / j[col][col];
            let pivot_row = j[col];
            for (v, p) in j[row].iter_mut().zip(pivot_row).skip(col) {
                *v -= m * p;
            }
            f[row] -= m * f[col];
        }
    }
    let mut x = [0.0; N];
    for row in (0..N).rev() {
        let mut s = f[row];
        for k in row + 1..N {
            s -= j[row][k] * x[k];
        }
        x[row] = s / j[row][row];
    }
    x.iter().all(|v| v.is_finite()).then_some(x)
}

#[cfg(test)]
#[path = "ceff_tests.rs"]
mod tests;
