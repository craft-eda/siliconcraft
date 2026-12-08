//! The waveform at a sink of a net whose driver is the waveform model.
//!
//! The driving point has the voltage that the solve of [`super::wave`] found: a piecewise
//! linear rise through the thresholds of the driver pin and, after the upper slew threshold,
//! the exponentials of the hold resistance into the pi ([`Solved::tail_terms`]). A sink sees
//! it through the one pole of its Elmore delay (O'Brien and Savarino, ICCAD 1989, eq. 2 and 3,
//! p. 395; the same pole as the sink rule of the effective capacitance model, [`super::sink`]).
//!
//! What is ours:
//! - The convolution is closed form. The response of a pole `tau` to a unit slope is
//!   `R(u) = u - tau (1 - e^{-u/tau})`, so the rise is the sum of `R` shifted to each vertex with
//!   the change of the slope there. After the last vertex the tail `1 - sum a e^{-p u}` through
//!   the pole is `1 - e^{-u/tau} - sum a / (1 - p tau) (e^{-p u} - e^{-u/tau})`, and the state
//!   of the pole at the vertex decays as `e^{-u/tau}`. A rate `p` that meets `1 / tau` is moved by a
//!   millionth, as for the poles of `ceff::Response`.
//! - The solve reads the arcs of the driver at the merged slew of the pin, as the driver resistance
//!   does, so its shape has a slew of its own. The sink sees only the merged slew, so the shape
//!   is stretched in time (and the rates of its tail shrink by the same factor) until the time
//!   between the slew thresholds of the driver pin is the merged slew times the derate
//!   ([`Shape::stretched`]). The slew growth to the sink is then measured on that shape.
//! - A single ramp from 0 to 1 is the shape of an ideal driver. The sink rule takes it as the
//!   ramp of `Rd = 0` (`wire::sink`), so its bits are those of the effective capacitance model.
//! - The crossing of a threshold is found by a safeguarded Newton search on the closed form
//!   with the slope `(v - y) / tau`, a bracket that shrinks with every step and a fixed number of
//!   steps at most, so it depends on the inputs only.

#![allow(
    clippy::many_single_char_names,
    reason = "the names of the waveform, the pole and the thresholds"
)]

use super::ceff::exp_neg;
use super::wave::{PIECES, Solved, Tail};

/// The vertices of a shape: the start at 0 and the end of each piece.
pub const POINTS: usize = PIECES + 1;

/// The most steps of a crossing search.
const STEPS: u32 = 100;

/// The driving-point voltage as a piecewise linear function of time with a tail: `v[k]` (a
/// fraction of the swing made) at `t[k]` ps, `t[0] = 0`, then, from the last vertex on, the tail
/// (or, with none, the last voltage held).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shape {
    n: usize,
    v: [f64; POINTS],
    t: [f64; POINTS],
    tail: Option<Tail>,
}

impl Shape {
    /// The unit ramp: 0 at time 0 and 1 at time 1, held. The shape of an ideal driver.
    #[must_use]
    pub fn ramp() -> Shape {
        let mut v = [0.0; POINTS];
        let mut t = [0.0; POINTS];
        v[1] = 1.0;
        t[1] = 1.0;
        Shape {
            n: 2,
            v,
            t,
            tail: None,
        }
    }

    /// The shape of a solve with the hold resistance `hold` ([`super::wave::hold_resistance`]).
    /// `None` when the hold resistance is not usable or the times do not increase.
    #[must_use]
    pub fn of(solved: &Solved, hold: f64) -> Option<Shape> {
        let tail = solved.tail_terms(hold)?;
        let mut v = [0.0; POINTS];
        let mut t = [0.0; POINTS];
        for k in 0..PIECES {
            v[k + 1] = solved.frac[k];
            t[k + 1] = solved.time[k] - solved.t_zero;
        }
        let shape = Shape {
            n: POINTS,
            v,
            t,
            tail: Some(tail),
        };
        shape.usable().then_some(shape)
    }

    /// Whether every number is finite, the times increase and the voltages do not fall.
    fn usable(&self) -> bool {
        let (v, t) = (&self.v[..self.n], &self.t[..self.n]);
        v.iter().chain(t).all(|x| x.is_finite())
            && t.windows(2).all(|w| w[0] < w[1])
            && v.windows(2).all(|w| w[0] <= w[1])
            && self.tail.is_none_or(|k| {
                k.a[..k.n].iter().chain(&k.p[..k.n]).all(|x| x.is_finite())
                    && k.p[..k.n].iter().all(|p| *p > 0.0)
            })
    }

    /// Whether this is the shape of an ideal driver, a single ramp.
    #[must_use]
    pub fn is_ramp(&self) -> bool {
        self.n == 2 && self.tail.is_none()
    }

    /// The time at which the driving point makes the fraction `p`, ps; NaN when it never does.
    #[must_use]
    pub fn crossing(&self, p: f64) -> f64 {
        let last = self.n - 1;
        if p <= self.v[0] {
            return self.t[0];
        }
        if p <= self.v[last] {
            let k = (1..=last).find(|&k| p <= self.v[k]).unwrap_or(last);
            let (v0, v1) = (self.v[k - 1], self.v[k]);
            let (t0, t1) = (self.t[k - 1], self.t[k]);
            // The end of the piece exactly, the start exactly, else the line between.
            return if p >= v1 {
                t1
            } else {
                t0 + (p - v0) / (v1 - v0) * (t1 - t0)
            };
        }
        let Some(tail) = self.tail else {
            return f64::NAN;
        };
        // 1 - sum a e^{-p u} = target: monotone in u, found by bisection on the time span in
        // which it settles.
        let slowest = tail.p[..tail.n]
            .iter()
            .copied()
            .fold(f64::INFINITY, f64::min);
        let (mut lo, mut hi) = (0.0, 60.0 / slowest);
        let at = |u: f64| {
            1.0 - (0..tail.n)
                .map(|k| tail.a[k] * exp_neg(-tail.p[k] * u))
                .sum::<f64>()
        };
        if at(hi).is_nan() || at(hi) < p {
            return f64::NAN;
        }
        for _ in 0..STEPS {
            let mid = f64::midpoint(lo, hi);
            if at(mid) < p {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        self.t[last] + f64::midpoint(lo, hi)
    }

    /// The shape stretched in time so that it takes `want` ps between the fractions `lo` and `hi`.
    /// `None` when it has no span between them or `want` is not positive.
    #[must_use]
    pub fn stretched(&self, lo: f64, hi: f64, want: f64) -> Option<Shape> {
        let span = self.crossing(hi) - self.crossing(lo);
        let s = want / span;
        if !(s.is_finite() && s > 0.0) {
            return None;
        }
        let mut out = *self;
        for k in 0..self.n {
            out.t[k] = self.t[k] * s;
        }
        if let Some(tail) = &mut out.tail {
            for k in 0..tail.n {
                tail.p[k] /= s;
            }
        }
        out.usable().then_some(out)
    }

    /// The voltage of the driving point at time `t`.
    fn at(&self, t: f64) -> f64 {
        let last = self.n - 1;
        if t <= self.t[0] {
            return self.v[0];
        }
        if t >= self.t[last] {
            let u = t - self.t[last];
            return match self.tail {
                Some(k) => 1.0 - (0..k.n).map(|i| k.a[i] * exp_neg(-k.p[i] * u)).sum::<f64>(),
                None => self.v[last],
            };
        }
        let k = (1..=last).find(|&k| t < self.t[k]).unwrap_or(last);
        let f = (t - self.t[k - 1]) / (self.t[k] - self.t[k - 1]);
        self.v[k - 1] + f * (self.v[k] - self.v[k - 1])
    }

    /// The waveform behind this one through a pole with time constant `tau` ps.
    #[must_use]
    pub fn through(&self, tau: f64) -> Through {
        let mut dm = [0.0; POINTS];
        let mut prev = 0.0;
        for (k, d) in dm.iter_mut().enumerate().take(self.n - 1) {
            let m = (self.v[k + 1] - self.v[k]) / (self.t[k + 1] - self.t[k]);
            *d = m - prev;
            prev = m;
        }
        // Without a tail the last voltage is held: the slope falls to 0 there.
        dm[self.n - 1] = if self.tail.is_none() { -prev } else { 0.0 };
        // A rate that meets the pole is moved by a relative millionth.
        let mut shape = *self;
        if let Some(k) = &mut shape.tail {
            for i in 0..k.n {
                if (k.p[i] * tau - 1.0).abs() < 1e-6 {
                    k.p[i] = (1.0 + 1e-6) / tau;
                }
            }
        }
        let mut out = Through {
            shape,
            tau,
            dm,
            y_end: 0.0,
        };
        out.y_end = out.rise(self.t[self.n - 1]);
        out
    }
}

/// The waveform at a sink: a [`Shape`] through the pole of the sink.
#[derive(Clone, Copy, Debug)]
pub struct Through {
    shape: Shape,
    tau: f64,
    /// The change of the slope at each vertex.
    dm: [f64; POINTS],
    /// The voltage at the sink at the last vertex of the shape.
    y_end: f64,
}

impl Through {
    /// The response of the pole to a unit slope for `u` ps.
    fn ramp(&self, u: f64) -> f64 {
        u - self.tau * (1.0 - exp_neg(-u / self.tau))
    }

    /// The sum of the shifted ramps at time `t`, valid up to the last vertex (and after it when
    /// the last voltage is held).
    fn rise(&self, t: f64) -> f64 {
        let s = &self.shape;
        (0..s.n)
            .filter(|&k| t > s.t[k])
            .map(|k| self.dm[k] * self.ramp(t - s.t[k]))
            .sum()
    }

    /// The voltage at the sink at time `t`.
    #[must_use]
    pub fn at(&self, t: f64) -> f64 {
        let s = &self.shape;
        let end = s.t[s.n - 1];
        match s.tail {
            Some(k) if t > end => {
                let u = t - end;
                let decay = exp_neg(-u / self.tau);
                let mut y = self.y_end * decay + (1.0 - decay);
                for i in 0..k.n {
                    y -= k.a[i] / (1.0 - k.p[i] * self.tau) * (exp_neg(-k.p[i] * u) - decay);
                }
                y
            }
            _ => self.rise(t),
        }
    }

    /// The first time the voltage at the sink makes the fraction `p`, ps; NaN when it does not.
    /// A safeguarded Newton search with the slope `(v - y) / tau`: the response of a pole to a
    /// rising input rises, so the first crossing is the only one.
    #[must_use]
    pub fn crossing(&self, p: f64) -> f64 {
        let s = &self.shape;
        let end = s.t[s.n - 1];
        let slowest = s.tail.map_or(1.0 / self.tau, |k| {
            k.p[..k.n].iter().fold(1.0 / self.tau, |m, p| m.min(*p))
        });
        let (mut lo, mut hi) = (0.0, end + 60.0 / slowest);
        let (f_lo, f_hi) = (self.at(lo) - p, self.at(hi) - p);
        if f_hi.is_nan() || f_lo.is_nan() || f_hi < 0.0 || f_lo > 0.0 {
            return f64::NAN;
        }
        let width = 1e-13 * (hi - lo);
        let guess = s.crossing(p);
        let mut t = if guess.is_finite() {
            guess + self.tau
        } else {
            f64::midpoint(lo, hi)
        };
        if !(t > lo && t < hi) {
            t = f64::midpoint(lo, hi);
        }
        for _ in 0..STEPS {
            let y = self.at(t);
            let resid = y - p;
            if resid.is_nan() {
                return f64::NAN;
            }
            if resid.abs() <= 1e-14 {
                return t;
            }
            if resid < 0.0 {
                lo = t;
            } else {
                hi = t;
            }
            if hi - lo <= width {
                break;
            }
            let next = t - resid * self.tau / (s.at(t) - y);
            t = if next > lo && next < hi {
                next
            } else {
                f64::midpoint(lo, hi)
            };
        }
        t
    }
}

#[cfg(test)]
#[path = "shape_tests.rs"]
pub(super) mod tests;
