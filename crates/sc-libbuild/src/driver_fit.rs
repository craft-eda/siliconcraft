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
//! A grid point that has no solution fails the whole arc and edge (never half of the points):
//! the slope of the delay or of the slew in the load is not positive, `kt / kd` is below the
//! current source limit (no `x`), or the thresholds are not `0 < a < b < c < 1`.

#![allow(
    clippy::many_single_char_names,
    reason = "the names of the ECS model and the thresholds"
)]

use libm::log1p;
use sc_db::library::{DriverWaves, Table, Thresholds, WaveSource};

use crate::ccs::{Edge, grid, levels, marks};

/// The largest `x` the bisection looks at: a ratio at or beyond the value of `x` here is a
/// current source for every purpose of the table.
const X_MAX: f64 = 1e6;

/// The steps of the bisection. Fixed, so the fit does not depend on the data.
const STEPS: u32 = 200;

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
    /// `Ig Rg` over the swing.
    pub x: f64,
    /// The resistance in kOhm (fF kOhm = ps).
    pub rg: f64,
    /// The output capacitance in fF.
    pub co: f64,
    /// The offset of the time axis in ps.
    pub to: f64,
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

/// The `x` in `(c, X_MAX]` whose ratio is `r`, by bisection; `None` when `r` is below the
/// current source limit `(c - a) / b` or not finite.
fn solve_x(m: &Marks, r: f64) -> Option<f64> {
    let limit = (m.c - m.a) / m.b;
    if !r.is_finite() || r < limit {
        return None;
    }
    if ratio(m, X_MAX) >= r {
        return Some(X_MAX);
    }
    // The ratio falls with `x`: it is infinite at `c`.
    let (mut lo, mut hi) = (m.c, X_MAX);
    for _ in 0..STEPS {
        let mid = f64::midpoint(lo, hi);
        if ratio(m, mid) > r {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    Some(f64::midpoint(lo, hi))
}

/// The source at the load `c` fF with the delay `td` and the slew `tt` (between the slew
/// thresholds, ps) and their slopes `kd` and `kt` in the load. `None` when there is no
/// solution.
pub(crate) fn fit_point(m: &Marks, c: f64, td: f64, tt: f64, kd: f64, kt: f64) -> Option<Ecs> {
    if !(m.usable() && c.is_finite() && td.is_finite() && tt > 0.0 && kd > 0.0 && kt > 0.0) {
        return None;
    }
    let x = solve_x(m, kt / kd)?;
    let rg = kd / -log1p(-m.b / x);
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
    let mut out = Vec::with_capacity(nv);
    for i in 0..slews.len() {
        let drow = &delay.values[i * n..(i + 1) * n];
        // The measured time between the thresholds.
        let trow: Vec<f64> = slew.values[i * n..(i + 1) * n]
            .iter()
            .map(|s| s * th.slew_derate)
            .collect();
        for j in 0..n {
            let e = fit_point(
                &m,
                loads[j],
                drow[j],
                trow[j],
                slope(loads, drow, j),
                slope(loads, &trow, j),
            )
            .ok_or((i, j))?;
            out.push(e);
        }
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
        let tau = e.rg * (load + e.co);
        let share = load / (load + e.co);
        for &v in &levels {
            time.push(e.to - tau * log1p(-v / e.x));
            current.push(sign * share * swing * (e.x - v) / e.rg);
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

#[cfg(test)]
#[path = "driver_fit_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "driver_fit_measure.rs"]
mod measure;
