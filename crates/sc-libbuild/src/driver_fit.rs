//! The fitted source of the driver waveform: an effective current source per grid point of the
//! delay and slew tables of an arc and output edge, for the edges that have no CCS waveform.
//!
//! The model is that of Korshak and Lee (ISQED 2001, eq. 1, p. 297): the driver is a DC current
//! `Ig` in parallel with a resistance `Rg` and a capacitance `Co`, with an offset `To` of the
//! time axis. Into a load `C` the output rises as
//!
//! `t(v) = To + Rg (C + Co) (-ln(1 - v / (Ig Rg)))`
//!
//! with `v` the fraction of the swing made. With `x = Ig Rg / swing`, the delay at the output
//! threshold `b` and the slew between the lower and upper slew thresholds `a` and `c` are
//! affine in the load, with the slopes
//!
//! `kd = Rg (-ln(1 - b / x))` and `kt = Rg ln((1 - a / x) / (1 - c / x))`.
//!
//! `x = 1` is a resistor to the rail, `x -> infinity` a current source. The ratio `kt / kd` fixes
//! `x` (it falls from infinity at `x = c` to `(c - a) / b` at infinity), `Rg` follows from `kd`,
//! `Co` from `tt = kt (C + Co)` and `To` from the delay. So the fit is exact at every grid point
//! of the tables by construction and needs no iteration but one bisection with a fixed number
//! of steps.
//!
//! `kd` and `kt` are the slopes of the tables in the load: central differences inside the load
//! axis, one-sided at its ends. The slew of the table times the derate is the time between the
//! slew thresholds.
//!
//! The record has the levels of the CCS source up to the upper slew threshold; above it the
//! solve holds the driver as a resistance. The current into the load is the share
//! `C / (C + Co)` of the source current `swing (x - v) / Rg`, with the sign of the library
//! (negative for a falling output). The reference time of every slew is 0: the delay of the
//! table is already measured from the input threshold. The fit never uses data of a pin other
//! than the two tables.
//!
//! Where `kt / kd` is below the limit `(c - a) / b` of a constant current no `x` exists: the
//! current of the driver is still rising while the output switches (a multi-stage cell, a slow
//! input), and no static source reaches the point. The point then takes the saturation case of
//! the model, a constant current (`1 / Rg = 0`, Korshak and Lee eq. 3 and 6, p. 297). The
//! current keeps the delay slope, `Ig = b swing / kd`, so the slew slope is the limit
//! `kt = (c - a) kd / b`; `Co = tt / kt - C` and `To` from the delay as before. The point is
//! exact at its grid point and is counted by `Ecs::constant_current`; applying it per point and
//! keeping the delay slope are ours.
//!
//! A grid point that has no solution even so fails the whole arc and edge (never half of the
//! points): the slope of the delay is not positive or not finite, the slew is not positive, the
//! slope of the slew is not finite, `kt / kd` is above the ratio at `x = c (1 + 1e-12)` (no `x`
//! resolves it in double precision), the capacitance `C + Co` is not positive, or the
//! thresholds are not `0 < a < b < c < 1`.

#![allow(
    clippy::many_single_char_names,
    reason = "the names of the ECS model and the thresholds"
)]

use craft_db::library::{DriverWaves, Table, Thresholds, WaveSource};
use libm::log1p;
use rayon::prelude::*;

use crate::ccs::{Edge, grid, levels, marks};

/// The largest `x` the bisection looks at: a ratio at or beyond the value of `x` here is a
/// current source for every purpose of the table.
const X_MAX: f64 = 1e6;

/// The lowest `x` the bisection looks at, over the upper slew threshold.
const X_MIN_REL: f64 = 1e-12;

/// The steps of the bisection. Fixed, so the fit does not depend on the data. The interval is
/// at most `X_MAX` wide and the result needs the last bit of an `x` of order 1, which
/// `log2(X_MAX / 2^-52) = 72` halvings reach; the test `the_bisection_has_no_steps_to_spare`
/// finds the result of this many steps equal in every bit to that of 200.
const STEPS: u32 = 75;

/// The thresholds of an edge as fractions of the swing made.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Marks {
    /// The lower slew threshold.
    pub a: f64,
    /// The output threshold.
    pub b: f64,
    /// The upper slew threshold.
    pub c: f64,
}

impl Marks {
    fn usable(&self) -> bool {
        0.0 < self.a && self.a < self.b && self.b < self.c && self.c < 1.0
    }
}

/// The effective current source of one grid point.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Ecs {
    /// `Ig Rg` over the swing; infinite for the constant current (see the module notes).
    pub x: f64,
    /// The resistance in kOhm (fF kOhm = ps). For the constant current, `kd / b`: the time of a
    /// fraction `v` of the swing is `To + Rg (C + Co) v` and the current is `swing / Rg`.
    pub rg: f64,
    /// The output capacitance in fF.
    pub co: f64,
    /// The offset of the time axis in ps.
    pub to: f64,
}

impl Ecs {
    /// Whether the point is the saturation case (constant current).
    pub(crate) fn constant_current(&self) -> bool {
        self.x.is_infinite()
    }

    /// The time at which the output has made the fraction `v` of the swing, at the load `c`.
    pub(crate) fn time(&self, c: f64, v: f64) -> f64 {
        let tau = self.rg * (c + self.co);
        if self.constant_current() {
            self.to + tau * v
        } else {
            self.to - tau * log1p(-v / self.x)
        }
    }

    /// The current into the load `c` at the fraction `v` of the swing, for a swing of `swing` V
    /// (the sign of a rising output).
    pub(crate) fn current(&self, c: f64, v: f64, swing: f64) -> f64 {
        let share = c / (c + self.co);
        if self.constant_current() {
            share * swing / self.rg
        } else {
            share * swing * (self.x - v) / self.rg
        }
    }
}

/// The slope of `v` over `axis` at index `j`: central difference inside the axis, one-sided at
/// its ends. `NAN` for an axis of one point.
pub(crate) fn slope(axis: &[f64], v: &[f64], j: usize) -> f64 {
    let n = axis.len();
    if n < 2 {
        return f64::NAN;
    }
    let (lo, hi) = (j.saturating_sub(1), (j + 1).min(n - 1));
    (v[hi] - v[lo]) / (axis[hi] - axis[lo])
}

/// `kt / kd` as a function of `x`.
fn ratio(m: &Marks, x: f64) -> f64 {
    (log1p(-m.a / x) - log1p(-m.c / x)) / -log1p(-m.b / x)
}

/// What the bisection found.
enum Solved {
    /// The `x` in `(c, X_MAX]` whose ratio is `r`.
    At(f64),
    /// `r` is below the current source limit `(c - a) / b`: there is no `x`.
    BelowLimit,
    /// `r` is not finite, or above the ratio at the lowest `x` looked at.
    None,
}

/// The `x` whose ratio is `r`, by bisection.
fn solve_x(m: &Marks, r: f64) -> Solved {
    solve_x_steps(m, r, STEPS)
}

/// [`solve_x`] with a number of bisection steps.
fn solve_x_steps(m: &Marks, r: f64, steps: u32) -> Solved {
    let limit = (m.c - m.a) / m.b;
    if r.is_nan() || r.is_infinite() {
        return Solved::None;
    }
    if r < limit {
        return Solved::BelowLimit;
    }
    if ratio(m, X_MAX) >= r {
        return Solved::At(X_MAX);
    }
    // The ratio falls with `x`: it is infinite at `c`. A ratio above that at the lowest `x`
    // looked at has no solution in double precision.
    let (mut lo, mut hi) = (m.c * (1.0 + X_MIN_REL), X_MAX);
    if ratio(m, lo) < r {
        return Solved::None;
    }
    for _ in 0..steps {
        let mid = f64::midpoint(lo, hi);
        if ratio(m, mid) > r {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    Solved::At(f64::midpoint(lo, hi))
}

/// The source at the load `c` fF with the delay `td` and the slew `tt` (between the slew
/// thresholds, ps) and their slopes `kd` and `kt` in the load. A `kt / kd` below the limit of a
/// constant current (or a `kt` that is not positive) gives the constant current that keeps the
/// delay slope. `None` when there is no solution.
pub(crate) fn fit_point(m: &Marks, c: f64, td: f64, tt: f64, kd: f64, kt: f64) -> Option<Ecs> {
    if !(m.usable()
        && c.is_finite()
        && td.is_finite()
        && tt.is_finite()
        && tt > 0.0
        && kd.is_finite()
        && kd > 0.0
        && kt.is_finite())
    {
        return None;
    }
    let constant = (f64::INFINITY, kd / m.b, (m.c - m.a) * kd / m.b);
    let (x, rg, kt) = if kt <= 0.0 {
        constant
    } else {
        match solve_x(m, kt / kd) {
            Solved::At(x) => (x, kd / -log1p(-m.b / x), kt),
            Solved::BelowLimit => constant,
            Solved::None => return None,
        }
    };
    let co = tt / kt - c;
    let to = td - kd * (c + co);
    (rg.is_finite() && rg > 0.0 && co.is_finite() && to.is_finite() && c + co > 0.0)
        .then_some(Ecs { x, rg, co, to })
}

/// The sources of every grid point of the delay and slew tables of an edge, row-major in input
/// slew then load.
///
/// `Err((i, j))` is the first grid point, in row-major order, that has no solution; a table that
/// is not input slew by load, or a slew table on other axes, fails at `(0, 0)`.
pub(crate) fn points(
    th: &Thresholds,
    edge: Edge,
    delay: &Table,
    slew: &Table,
) -> Result<Vec<Ecs>, (usize, usize)> {
    let (a, b, c) = marks(th, edge);
    let m = Marks { a, b, c };
    let Some((slews, loads)) = grid(delay) else {
        return Err((0, 0));
    };
    let n = loads.len();
    let nv = slews.len() * n;
    if grid(slew) != Some((slews, loads))
        || delay.values.len() != nv
        || slew.values.len() != nv
        || !m.usable()
        || !th.slew_derate.is_finite()
        || th.slew_derate <= 0.0
    {
        return Err((0, 0));
    }
    // The rows of input slew are independent: one task each, joined in row order, so the first
    // grid point without a solution and every value are those of a serial run at any thread
    // count. A task holds one row of slews and sources (`2 n` values and `n` sources), so the
    // peak is threads times one row of the table.
    let rows: Vec<Result<Vec<Ecs>, usize>> = (0..slews.len())
        .into_par_iter()
        .map(|i| {
            let drow = &delay.values[i * n..(i + 1) * n];
            // The measured time between the thresholds.
            let trow: Vec<f64> = slew.values[i * n..(i + 1) * n]
                .iter()
                .map(|s| s * th.slew_derate)
                .collect();
            (0..n)
                .map(|j| {
                    fit_point(
                        &m,
                        loads[j],
                        drow[j],
                        trow[j],
                        slope(loads, drow, j),
                        slope(loads, &trow, j),
                    )
                    .ok_or(j)
                })
                .collect()
        })
        .collect();
    let mut out = Vec::with_capacity(nv);
    for (i, row) in rows.into_iter().enumerate() {
        out.extend(row.map_err(|j| (i, j))?);
    }
    Ok(out)
}

/// The fitted waveform of the edge from its delay and slew tables, for a swing of `swing` V.
///
/// `Err((i, j))` as for [`points`]; a swing that is not positive fails at `(0, 0)`.
pub(crate) fn fit(
    th: &Thresholds,
    edge: Edge,
    delay: &Table,
    slew: &Table,
    swing: f64,
) -> Result<DriverWaves, (usize, usize)> {
    if !(swing.is_finite() && swing > 0.0) {
        return Err((0, 0));
    }
    let sources = points(th, edge, delay, slew)?;
    let (_, _, c) = marks(th, edge);
    let (slews, loads) = grid(delay).ok_or((0, 0))?;
    let levels: Vec<f64> = levels(th, edge)
        .into_iter()
        .filter(|l| *l <= c + 1e-9)
        .collect();
    let sign = match edge {
        Edge::Rise => 1.0,
        Edge::Fall => -1.0,
    };
    let mut time = Vec::with_capacity(sources.len() * levels.len());
    let mut current = Vec::with_capacity(sources.len() * levels.len());
    for (k, e) in sources.iter().enumerate() {
        let load = loads[k % loads.len()];
        for &v in &levels {
            time.push(e.time(load, v));
            current.push(sign * e.current(load, v, swing));
        }
    }
    let mut wave = DriverWaves {
        slew: slews.to_vec(),
        load: loads.to_vec(),
        levels,
        time,
        current,
        reference: vec![0.0; slews.len()],
        swing,
        source: WaveSource::Fit,
    };
    wave.normalise_zeros();
    Ok(wave)
}

/// Why [`fit_tables`] gave no record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FitFail {
    /// The tables are not on one grid of input slew and load.
    NoGrid,
    /// The swing is not known or not positive.
    NoSwing,
    /// The first grid point (row-major) with no solution: the indices on the input slew and the
    /// load axis.
    NoSolution(usize, usize),
}

/// The fitted waveform of the output edge `rise` of a delay and a slew table on one grid of
/// input slew and load: the record the library build fits for an edge with no CCS waveform, for
/// a caller that has new tables (a characterisation) and needs the record of the same source.
/// `swing` gives the swing in V, asked for after the grid is checked (the library build says
/// that it is missing once for a file, and only for an edge it can fit).
///
/// # Errors
/// [`FitFail`].
pub fn fit_tables(
    th: &Thresholds,
    rise: bool,
    delay: &Table,
    slew: &Table,
    swing: impl FnOnce() -> Option<f64>,
) -> Result<DriverWaves, FitFail> {
    if grid(delay).is_none() || grid(delay) != grid(slew) {
        return Err(FitFail::NoGrid);
    }
    let swing = swing()
        .filter(|s| s.is_finite() && *s > 0.0)
        .ok_or(FitFail::NoSwing)?;
    let edge = if rise { Edge::Rise } else { Edge::Fall };
    fit(th, edge, delay, slew, swing).map_err(|(i, j)| FitFail::NoSolution(i, j))
}

#[cfg(test)]
#[path = "driver_fit_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "driver_fit_measure.rs"]
mod measure;
