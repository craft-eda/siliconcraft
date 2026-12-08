//! The waveform at a sink of a net whose driver is the waveform model.
//!
//! The driving point has the voltage that the solve of [`super::wave`] found: a rise through the
//! vertices at the thresholds of the driver pin and, after the upper slew threshold, the
//! exponentials of the hold resistance into the pi ([`Solved::tail_terms`]). A sink sees
//! it through the one pole of its Elmore delay (O'Brien and Savarino, ICCAD 1989, eq. 2 and 3,
//! p. 395; the same pole as the sink rule of the effective capacitance model, [`super::sink`]).
//!
//! What is ours:
//! - The vertices are joined by a monotone cubic (Fritsch and Carlson, SIAM J. Numer. Anal.
//!   17(2), 1980, [@fritsch80]), not by lines. The solve gives the voltage at the thresholds only;
//!   the pole behind a slope break at the delay threshold reads the slope before the break as lag
//!   and the one after it as the rate to make it up, so a sink would cross late. The current of a
//!   driver is continuous, so its voltage has no corner. Garyfallou et al. use the pieces for the
//!   crossings at the thresholds only, which stay the solve's here: the cubic passes through every
//!   vertex. The slope at an inner vertex is the weighted harmonic mean of the slopes of its two
//!   pieces (zero when they differ in sign), the slope at the first and at the last vertex is that of
//!   its piece, so the curve is monotone. A single ramp (an ideal driver) stays a line.
//! - The convolution is closed form. The response of a pole `tau` to a unit slope is
//!   `R(u) = u - tau (1 - e^{-u/tau})`, so the rise is the sum of `R` shifted to each vertex with
//!   the change of the slope there. After the last vertex the tail `1 - sum a e^{-p u}` through
//!   the pole is `1 - e^{-u/tau} - sum a / (1 - p tau) (e^{-p u} - e^{-u/tau})`, and the state
//!   of the pole at the vertex decays as `e^{-u/tau}`. On a cubic piece `v` of one pole the response is
//!   `q(x) + (y0 - q(0)) e^{-x/tau}` with `q = v - tau v' + tau^2 v'' - tau^3 v'''`, `y0` the state
//!   at the start of the piece. A rate `p` that meets `1 / tau` is moved by a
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
    /// The slope of the monotone cubic at each vertex (fraction per ps); `None` joins the vertices
    /// by lines.
    m: Option<[f64; POINTS]>,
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
            m: None,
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
        let mut shape = Shape {
            n: POINTS,
            v,
            t,
            m: None,
            tail: Some(tail),
        };
        if shape.usable() {
            shape.m = Some(monotone_slopes(&shape.v[..POINTS], &shape.t[..POINTS]));
        }
        shape.usable().then_some(shape)
    }

    /// Whether every number is finite, the times increase and the voltages do not fall.
    fn usable(&self) -> bool {
        let (v, t) = (&self.v[..self.n], &self.t[..self.n]);
        v.iter().chain(t).all(|x| x.is_finite())
            && t.windows(2).all(|w| w[0] < w[1])
            && v.windows(2).all(|w| w[0] <= w[1])
            && self
                .m
                .is_none_or(|m| m[..self.n].iter().all(|x| x.is_finite() && *x >= 0.0))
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
            if p >= v1 {
                return t1;
            }
            if self.m.is_some() {
                return t0 + self.cubic_crossing(k - 1, p);
            }
            return t0 + (p - v0) / (v1 - v0) * (t1 - t0);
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
        if let Some(m) = &mut out.m {
            for x in &mut m[..self.n] {
                *x /= s;
            }
        }
        if let Some(tail) = &mut out.tail {
            for k in 0..tail.n {
                tail.p[k] /= s;
            }
        }
        out.usable().then_some(out)
    }

    /// The voltage of the driving point at time `t`.
    pub(in crate::wire) fn at(&self, t: f64) -> f64 {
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
        if self.m.is_some() {
            let [c0, c1, c2, c3] = self.coefficients(k - 1);
            let x = t - self.t[k - 1];
            return c0 + x * (c1 + x * (c2 + x * c3));
        }
        let f = (t - self.t[k - 1]) / (self.t[k] - self.t[k - 1]);
        self.v[k - 1] + f * (self.v[k] - self.v[k - 1])
    }

    /// The cubic `c0 + c1 x + c2 x^2 + c3 x^3` of the piece from vertex `k` to `k + 1`, `x` the
    /// time since vertex `k`. Only for a shape with slopes.
    fn coefficients(&self, k: usize) -> [f64; 4] {
        let m = self.m.unwrap_or([0.0; POINTS]);
        let h = self.t[k + 1] - self.t[k];
        let d = (self.v[k + 1] - self.v[k]) / h;
        [
            self.v[k],
            m[k],
            (3.0 * d - 2.0 * m[k] - m[k + 1]) / h,
            (m[k] + m[k + 1] - 2.0 * d) / (h * h),
        ]
    }

    /// The time since vertex `k` at which the cubic of the piece to `k + 1` makes `p`, by bisection
    /// (the cubic is monotone).
    fn cubic_crossing(&self, k: usize, p: f64) -> f64 {
        let [c0, c1, c2, c3] = self.coefficients(k);
        let (mut lo, mut hi) = (0.0, self.t[k + 1] - self.t[k]);
        for _ in 0..STEPS {
            let mid = f64::midpoint(lo, hi);
            if c0 + mid * (c1 + mid * (c2 + mid * c3)) < p {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        f64::midpoint(lo, hi)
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
            y: [0.0; POINTS],
            y_end: 0.0,
        };
        if self.m.is_some() {
            // The state of the pole at each vertex, from the one before.
            for k in 0..self.n - 1 {
                out.y[k + 1] = out.cubic_state(k, self.t[k + 1] - self.t[k]);
            }
            out.y_end = out.y[self.n - 1];
        } else {
            out.y_end = out.rise(self.t[self.n - 1]);
        }
        out
    }
}

/// The waveform at a sink: a [`Shape`] through the pole of the sink.
#[derive(Clone, Copy, Debug)]
pub struct Through {
    shape: Shape,
    tau: f64,
    /// The change of the slope at each vertex (lines only).
    dm: [f64; POINTS],
    /// The voltage at the sink at each vertex (cubics only).
    y: [f64; POINTS],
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

    /// The voltage at the sink `x` ps after vertex `k`, on the cubic piece that starts there:
    /// `q(x) + (y0 - q(0)) e^{-x/tau}` with `q = v - tau v' + tau^2 v'' - tau^3 v'''`.
    fn cubic_state(&self, k: usize, x: f64) -> f64 {
        let [c0, c1, c2, c3] = self.shape.coefficients(k);
        let tau = self.tau;
        let q = |x: f64| {
            let v = c0 + x * (c1 + x * (c2 + x * c3));
            let d1 = c1 + x * (2.0 * c2 + 3.0 * c3 * x);
            let d2 = 2.0 * c2 + 6.0 * c3 * x;
            v - tau * (d1 - tau * (d2 - tau * 6.0 * c3))
        };
        q(x) + (self.y[k] - q(0.0)) * exp_neg(-x / tau)
    }

    /// The voltage at the sink at time `t`.
    #[must_use]
    pub fn at(&self, t: f64) -> f64 {
        let s = &self.shape;
        let end = s.t[s.n - 1];
        if s.m.is_some() && t <= end {
            if t <= 0.0 {
                return 0.0;
            }
            let k = (1..s.n).find(|&k| t < s.t[k]).unwrap_or(s.n - 1) - 1;
            return self.cubic_state(k, t - s.t[k]);
        }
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
            _ if s.m.is_some() => {
                // The last voltage held.
                let v = s.v[s.n - 1];
                v + (self.y_end - v) * exp_neg(-(t - end) / self.tau)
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

/// The slopes of the monotone cubic through the points `(t, v)` (Fritsch and Carlson 1980): at an
/// inner vertex the weighted harmonic mean of the slopes of its two pieces (zero when they differ
/// in sign or one is flat), at the ends the slope of the piece there. At least two points.
fn monotone_slopes(v: &[f64], t: &[f64]) -> [f64; POINTS] {
    let n = v.len();
    let h = |i: usize| t[i + 1] - t[i];
    let d = |i: usize| (v[i + 1] - v[i]) / h(i);
    let mut m = [0.0; POINTS];
    m[0] = d(0);
    m[n - 1] = d(n - 2);
    #[allow(
        clippy::needless_range_loop,
        reason = "the neighbours of vertex i are read by index"
    )]
    for i in 1..n - 1 {
        let (d0, d1) = (d(i - 1), d(i));
        if d0 * d1 > 0.0 {
            let w1 = 2.0 * h(i) + h(i - 1);
            let w2 = h(i) + 2.0 * h(i - 1);
            m[i] = (w1 + w2) / (w1 / d0 + w2 / d1);
        }
    }
    m
}

#[cfg(test)]
#[path = "shape_tests.rs"]
pub(super) mod tests;
