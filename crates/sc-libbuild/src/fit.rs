//! Fitted cell delay: `d = a + b*h + c*s + e*ln(s)` per timing arc and output edge.
//!
//! `h = C_load / C_in` is the gain, with `C_in` the `Master::gain_cap_ff` of the arc's `from` pin, and `s`
//! is the input slew in ps. The model is the logical-effort line `d = p + g*h` (Sutherland,
//! Sproull and Harris, "Logical Effort: Designing Fast CMOS Circuits", 1999) with `p` a
//! function of the input slew. The output slew is the line `s_out = f + g*h`. The decision and
//! its evidence are on the design page "Cell delay model".
//!
//! # Reference slew
//!
//! The slew samples are multiples of the reference slew `S_ref`. [`reference_slew_ps`] finds it
//! as the fixed point of the smallest inverter driving 4 times its input capacitance (FO4):
//! `s = mean(rise_transition(s, load), fall_transition(s, load))`. A library without an inverter
//! that has both transition tables (only the smallest inverter is checked) uses the median input-slew axis value of its delay tables,
//! with warning `LB0031`. A fixed point that is not reached in 20 iterations is error `LB0032`.
//!
//! # Samples
//!
//! For each arc and edge, the gains `h_i = gain_min + gain_step*i` and the slews
//! `s_j = S_ref * slew_lo * (slew_hi/slew_lo)^(j/(slew_samples-1))` give
//! `gain_samples * slew_samples` points `(h_i*C_in, s_j)`. A point outside the table axes is
//! clipped to them and counted in `clamped`. The delay at a point is the bilinear interpolation
//! of the NLDM table.
//!
//! # Solver
//!
//! Least squares by Householder QR on unit-norm scaled columns, in f64. Samples run gain major
//! and slew minor, and all sums run in that order, so the result is deterministic.
//!
//! # Guard
//!
//! If `c + e/s < 0` at either end of the table's slew axis, the arc edge is refitted without
//! the log term (`LB0033`). A final fit with `b < 0`, or with `c < 0` and no log term, is kept
//! and reported (`LB0034`). Slopes within `1e-9` of zero count as zero.
//!
//! # Outcomes, none of them silent
//!
//! - Every delay table the arc has (`cell_rise`, `cell_fall` or both) has exactly one `LoadFf`
//!   axis and `C_in > 0`: the arc gets a fit for each of those edges. An arc with one table
//!   (asynchronous clear and preset) has a fit for that edge only.
//! - Fewer than 2 distinct sampled loads: `b = 0` and a folded `LB0009` warning.
//! - A library whose delay tables all lack a slew axis has no reference slew (`ref_slew` is
//!   `None`); its arcs get `a + b*h` and the slew range `[0, 0]`.
//! - A singular least squares problem: no fit and a folded `LB0009` warning.
//! - Fewer than 2 distinct sampled slews drop the slew terms, fewer than 3 the log term: folded
//!   note `LB0036`.
//! - An output slew fit with a negative input-slew term `k` is made again without it (`k = 0`)
//!   and reported (`LB0129`).
//! - A missing or unusable transition table: no output slew fit for that edge, folded note
//!   `LB0035`.
//! - `C_in <= 0`: no fit, folded `LB0010` warning.
//! - A constant table, a table without a `LoadFf` axis, or no `cell_rise` and no
//!   `cell_fall`: no fit and a folded `LB0027` note that names the reason.
//! - Arc kinds other than `Combinational`, `RisingEdge`, `FallingEdge`, `ThreeStateEnable`,
//!   `ThreeStateDisable`, `Clear` and `Preset` (checks, pulse width) are not fitted.
//! - A table with a value or axis point that is not finite is `LB0007`, one above 1e9 in
//!   magnitude is `LB0030`, and a malformed table is `LB0015`. None of them gets a fit, and no
//!   value is ever replaced by 0. A fit with a non-finite result is `LB0007`.
//! - A delay table that is all zero: no fit and a folded `LB0027` note.
//! - Arcs between the same pins with different `when` conditions are separate arcs, and each
//!   is fitted.
//! - The build ends with one `LB0043` note that summarises the fit quality ([`FitSummary`]).
//! - A reference slew that is not finite and positive is `LB0032`.
//! - An arc whose `from` pin index is out of range is `LB0025`.

use craft_api::diag::Diagnostic;
use craft_db::library::{
    ArcKind, Fit, FittedDelay, FnVar, Function, Library, Master, PinDirection, PinUse, RefSlew,
    RefSlewSource, SlewFit, Table, TableVar, TimingArc,
};
use std::sync::Arc;

use crate::codes::{
    LB0007, LB0009, LB0010, LB0015, LB0025, LB0027, LB0029, LB0030, LB0031, LB0032, LB0033, LB0034,
    LB0035, LB0036, LB0043, LB0083, LB0129,
};
use crate::ctx::Ctx;
use crate::units::MAX_TABLE_VALUE;

/// The reference method name that goes into the knob bytes.
const REFERENCE: &str = "fo4_smallest_inverter";

/// Slopes above `-TOL` count as non-negative.
const TOL: f64 = 1e-9;

/// The knobs of the delay fit. All of them go into the input hash. Provenance: `measured`, see
/// the design page "Cell delay model".
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FitKnobs {
    /// The smallest sampled gain.
    pub gain_min: f64,
    /// The step between sampled gains.
    pub gain_step: f64,
    /// The number of sampled gains.
    pub gain_samples: u32,
    /// The smallest sampled slew, in multiples of the reference slew.
    pub slew_lo: f64,
    /// The largest sampled slew, in multiples of the reference slew.
    pub slew_hi: f64,
    /// The number of sampled slews, log spaced from `slew_lo` to `slew_hi`.
    pub slew_samples: u32,
    /// Whether the fit has the `ln(s)` term.
    pub log_term: bool,
}

impl Default for FitKnobs {
    fn default() -> Self {
        Self {
            gain_min: 0.5,
            gain_step: 0.25,
            gain_samples: 16,
            slew_lo: 0.25,
            slew_hi: 8.0,
            slew_samples: 9,
            log_term: true,
        }
    }
}

impl FitKnobs {
    /// The knob bytes that go into the input hash: the bits of `gain_min` and `gain_step` as
    /// little-endian `u64`, `gain_samples` as a little-endian `u32`, the bits of `slew_lo` and
    /// `slew_hi`, `slew_samples`, `log_term` as one byte, then the reference method name with a
    /// one-byte length.
    #[must_use]
    pub fn canonical_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(64);
        out.extend_from_slice(&self.gain_min.to_bits().to_le_bytes());
        out.extend_from_slice(&self.gain_step.to_bits().to_le_bytes());
        out.extend_from_slice(&self.gain_samples.to_le_bytes());
        out.extend_from_slice(&self.slew_lo.to_bits().to_le_bytes());
        out.extend_from_slice(&self.slew_hi.to_bits().to_le_bytes());
        out.extend_from_slice(&self.slew_samples.to_le_bytes());
        out.push(u8::from(self.log_term));
        out.push(u8::try_from(REFERENCE.len()).unwrap_or(0));
        out.extend_from_slice(REFERENCE.as_bytes());
        out
    }

    /// Checks the knobs. Reports `LB0007` for a value that is not finite, `LB0030` for a value
    /// out of range and `LB0029` for more than 65535 samples. Returns whether they are usable.
    pub(crate) fn check(&self, ctx: &mut Ctx) -> bool {
        let floats = [
            ("gain_min", self.gain_min),
            ("gain_step", self.gain_step),
            ("slew_lo", self.slew_lo),
            ("slew_hi", self.slew_hi),
        ];
        let mut ok = true;
        for (n, v) in floats {
            if !v.is_finite() {
                ctx.emit(LB0007, format!("fit knob {n} is not finite"), None);
                ok = false;
            }
        }
        if !ok {
            return false;
        }
        let mut range = |bad: bool, what: &str| {
            if bad {
                ctx.emit(LB0030, format!("fit knob out of range: {what}"), None);
                ok = false;
            }
        };
        range(self.gain_min <= 0.0, "gain_min must be positive");
        range(self.gain_step <= 0.0, "gain_step must be positive");
        range(self.gain_samples == 0, "gain_samples must be at least 1");
        range(self.slew_lo <= 0.0, "slew_lo must be positive");
        range(
            self.slew_hi < self.slew_lo,
            "slew_hi must be at least slew_lo",
        );
        range(self.slew_samples == 0, "slew_samples must be at least 1");
        if !ok {
            return false;
        }
        if u64::from(self.gain_samples) * u64::from(self.slew_samples) > u64::from(u16::MAX) {
            ctx.emit(
                LB0029,
                "fit knobs give more than 65535 samples per arc and edge",
                None,
            );
            return false;
        }
        true
    }

    /// The gain of sample `i`.
    #[allow(clippy::cast_precision_loss, reason = "i is far below 2^52")]
    fn gain(&self, i: u32) -> f64 {
        self.gain_min + self.gain_step * f64::from(i)
    }

    /// The sampled slews for reference slew `s_ref`, ascending.
    #[must_use]
    pub(crate) fn slews(&self, s_ref: f64) -> Vec<f64> {
        let n = self.slew_samples;
        (0..n)
            .map(|j| {
                let x = if n > 1 {
                    f64::from(j) / f64::from(n - 1)
                } else {
                    0.0
                };
                s_ref * self.slew_lo * libm::pow(self.slew_hi / self.slew_lo, x)
            })
            .collect()
    }
}

/// The index of the `LoadFf` axis of `t` (1 or 2), if it has exactly one.
fn load_axis(t: &Table) -> Option<u8> {
    match (t.var_1, t.var_2) {
        (Some(TableVar::LoadFf), v2) if v2 != Some(TableVar::LoadFf) => Some(1),
        (v1, Some(TableVar::LoadFf)) if v1.is_some() && v1 != Some(TableVar::LoadFf) => Some(2),
        _ => None,
    }
}

/// The loads of `t` in fF, if it has exactly one `LoadFf` axis.
fn loads(t: &Table) -> Option<&[f64]> {
    match load_axis(t)? {
        1 => Some(&t.index_1),
        _ => Some(&t.index_2),
    }
}

/// A table with one load axis and, optionally, one slew axis.
struct Grid<'a> {
    loads: &'a [f64],
    slews: Option<&'a [f64]>,
    values: &'a [f64],
    /// Whether the load axis is `index_1`.
    load_first: bool,
}

/// A table lookup: the value and the clipped coordinates.
struct Point {
    value: f64,
    s: f64,
    load: f64,
    clipped: bool,
}

/// The clipped `x` and whether it was clipped.
fn clip(axis: &[f64], x: f64) -> (f64, bool) {
    let (lo, hi) = (axis[0], axis[axis.len() - 1]);
    if x < lo {
        (lo, true)
    } else if x > hi {
        (hi, true)
    } else {
        (x, false)
    }
}

/// The lower index and the fraction of `x` (inside the axis) between it and the next point.
fn bracket(axis: &[f64], x: f64) -> (usize, f64) {
    if axis.len() < 2 {
        return (0, 0.0);
    }
    let lo = axis
        .partition_point(|a| *a <= x)
        .saturating_sub(1)
        .min(axis.len() - 2);
    (lo, (x - axis[lo]) / (axis[lo + 1] - axis[lo]))
}

impl<'a> Grid<'a> {
    /// The grid of `t`. `None` when `t` has no single load axis or is malformed (an axis is
    /// empty or `values` has the wrong length).
    fn new(t: &'a Table) -> Option<Self> {
        let axis = load_axis(t)?;
        let n_1 = t.index_1.len();
        let n_2 = t.index_2.len().max(1);
        let axis_ok = if axis == 1 {
            n_1 > 0
        } else {
            n_1 > 0 && !t.index_2.is_empty()
        };
        if !axis_ok || t.values.len() != n_1 * n_2 {
            return None;
        }
        let (loads, other) = if axis == 1 {
            (&t.index_1, &t.index_2)
        } else {
            (&t.index_2, &t.index_1)
        };
        Some(Self {
            loads,
            slews: (!other.is_empty()).then_some(other.as_slice()),
            values: &t.values,
            load_first: axis == 1,
        })
    }

    fn at(&self, si: usize, li: usize) -> f64 {
        if self.load_first {
            self.values[li * self.slews.map_or(1, <[f64]>::len) + si]
        } else {
            self.values[si * self.loads.len() + li]
        }
    }

    /// Bilinear interpolation at `(s, load)`, clipped to the axes: the fit samples only the
    /// region the tables cover and counts the clipped points (not the timer's lookup).
    fn lookup(&self, s: f64, load: f64) -> Point {
        let (s, s_clip) = self.slews.map_or((s, false), |a| clip(a, s));
        let (load, l_clip) = clip(self.loads, load);
        let (si, st) = self.slews.map_or((0, 0.0), |a| bracket(a, s));
        let (li, lt) = bracket(self.loads, load);
        let si1 = self.slews.map_or(0, |a| (si + 1).min(a.len() - 1));
        let li1 = (li + 1).min(self.loads.len() - 1);
        let row = |sj: usize| (1.0 - lt) * self.at(sj, li) + lt * self.at(sj, li1);
        Point {
            value: (1.0 - st) * row(si) + st * row(si1),
            s,
            load,
            clipped: s_clip || l_clip,
        }
    }
}

/// The samples of one table: coordinates after clipping, values and the clipped count.
struct Samples {
    h: Vec<f64>,
    s: Vec<f64>,
    y: Vec<f64>,
    clamped: usize,
}

fn sample(g: &Grid<'_>, c_in_ff: f64, slews: &[f64], knobs: &FitKnobs) -> Samples {
    let n = slews.len() * knobs.gain_samples as usize;
    let mut out = Samples {
        h: Vec::with_capacity(n),
        s: Vec::with_capacity(n),
        y: Vec::with_capacity(n),
        clamped: 0,
    };
    for i in 0..knobs.gain_samples {
        let h = knobs.gain(i);
        let load = h * c_in_ff;
        for &s in slews {
            let p = g.lookup(s, load);
            out.h.push(if p.load.to_bits() == load.to_bits() {
                h
            } else {
                p.load / c_in_ff
            });
            out.s.push(p.s);
            out.y.push(p.value);
            out.clamped += usize::from(p.clipped);
        }
    }
    out
}

/// The number of distinct values.
fn distinct(v: &[f64]) -> usize {
    let mut s = v.to_vec();
    s.sort_by(f64::total_cmp);
    s.dedup();
    s.len()
}

/// Least squares of `y` on `cols` by Householder QR with unit-norm column scaling. `None` when
/// a column is zero or the columns are numerically dependent.
#[allow(
    clippy::many_single_char_names,
    reason = "a, b, c, e, f, g, h, k, v, x, y are the names of the formulas"
)]
fn lsq(cols: &[Vec<f64>], y: &[f64]) -> Option<Vec<f64>> {
    let k = cols.len();
    let mut a: Vec<Vec<f64>> = cols.to_vec();
    let mut scale = vec![1.0; k];
    for (c, sc) in a.iter_mut().zip(&mut scale) {
        let n = c.iter().map(|x| x * x).sum::<f64>().sqrt();
        if n.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) || !n.is_finite() {
            return None;
        }
        for x in c.iter_mut() {
            *x /= n;
        }
        *sc = n;
    }
    let mut b = y.to_vec();
    for j in 0..k {
        let norm = a[j][j..].iter().map(|x| x * x).sum::<f64>().sqrt();
        if norm < 1e-10 {
            return None;
        }
        let alpha = if a[j][j] > 0.0 { -norm } else { norm };
        let mut v = a[j][j..].to_vec();
        v[0] -= alpha;
        let vv = v.iter().map(|x| x * x).sum::<f64>();
        for col in a[j..].iter_mut().chain(std::iter::once(&mut b)) {
            let dot: f64 = v.iter().zip(&col[j..]).map(|(p, q)| p * q).sum();
            let f = 2.0 * dot / vv;
            for (q, p) in col[j..].iter_mut().zip(&v) {
                *q -= f * p;
            }
        }
    }
    let mut x = vec![0.0; k];
    for j in (0..k).rev() {
        let tail: f64 = ((j + 1)..k).map(|l| a[l][j] * x[l]).sum();
        x[j] = (b[j] - tail) / a[j][j];
    }
    Some(x.iter().zip(&scale).map(|(x, s)| x / s).collect())
}

/// Which terms a plane fit uses.
#[derive(Clone, Copy)]
struct Terms {
    h: bool,
    s: bool,
    ln: bool,
}

/// Fits `a + b*h + c*s + e*ln(s)` with the terms of `t`. Returns `[a, b, c, e]`.
#[allow(
    clippy::many_single_char_names,
    reason = "a, b, c, e, f, g, h, k, v, x, y are the names of the formulas"
)]
fn solve(smp: &Samples, t: Terms) -> Option<[f64; 4]> {
    let mut cols = vec![vec![1.0; smp.y.len()]];
    if t.h {
        cols.push(smp.h.clone());
    }
    if t.s {
        cols.push(smp.s.clone());
    }
    if t.ln {
        cols.push(smp.s.iter().map(|s| libm::log(*s)).collect());
    }
    let x = lsq(&cols, &smp.y)?;
    let mut it = x.into_iter();
    let a = it.next()?;
    let b = if t.h { it.next()? } else { 0.0 };
    let c = if t.s { it.next()? } else { 0.0 };
    let e = if t.ln { it.next()? } else { 0.0 };
    Some([a, b, c, e])
}

/// The result of one edge fit and what it has to report.
#[allow(clippy::struct_excessive_bools, reason = "one flag per diagnostic")]
struct EdgeFit {
    fit: Fit,
    /// The guard refitted without the log term.
    guard: bool,
    /// Fewer than 2 distinct loads: no gain term.
    one_load: bool,
    /// Slew terms or the log term dropped for too few distinct slews.
    few_slews: bool,
    neg_b: bool,
    neg_c: bool,
}

/// Why a plane fit failed.
enum PlaneError {
    /// The least squares problem is singular.
    Singular,
    /// A result is not finite.
    NotFinite,
}

/// The extremes of `v`: `(min, max)`.
fn extremes(v: &[f64]) -> (f64, f64) {
    v.iter()
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), &x| {
            (lo.min(x), hi.max(x))
        })
}

/// Fits the delay plane to the samples of `g`.
#[allow(
    clippy::many_single_char_names,
    reason = "a, b, c, d, e, h, s are the names of the formulas"
)]
fn fit_plane(g: &Grid<'_>, smp: &Samples, knobs: &FitKnobs) -> Result<EdgeFit, PlaneError> {
    let n_h = distinct(&smp.h);
    let n_s = if g.slews.is_some_and(|a| a.len() >= 2) {
        distinct(&smp.s)
    } else {
        1
    };
    let mut t = Terms {
        h: n_h >= 2,
        s: n_s >= 2,
        ln: knobs.log_term && n_s >= 3,
    };
    let few_slews = n_s < 2 || (knobs.log_term && n_s < 3);
    let mut sol = solve(smp, t).ok_or(PlaneError::Singular)?;
    let mut guard = false;
    if t.ln {
        let a = g.slews.ok_or(PlaneError::Singular)?;
        let lo = a[0].max(f64::MIN_POSITIVE);
        let hi = a[a.len() - 1];
        let d = |s: f64| sol[2] + sol[3] / s;
        if d(lo) < -TOL || d(hi) < -TOL {
            guard = true;
            t.ln = false;
            sol = solve(smp, t).ok_or(PlaneError::Singular)?;
        }
    }
    let [a, b, c, e] = sol;
    let (mut sr, mut max) = (0.0, 0.0_f64);
    for k in 0..smp.y.len() {
        let ln = if t.ln { libm::log(smp.s[k]) } else { 0.0 };
        let r = smp.y[k] - (a + b * smp.h[k] + c * smp.s[k] + e * ln);
        sr += r * r;
        max = max.max(r.abs());
    }
    #[allow(
        clippy::cast_precision_loss,
        reason = "sample counts are far below 2^52"
    )]
    let rms = (sr / smp.y.len() as f64).sqrt();
    // The sampled slews mean nothing for a table without a slew axis.
    let (s_lo, s_hi) = if g.slews.is_some() {
        extremes(&smp.s)
    } else {
        (0.0, 0.0)
    };
    let (h_lo, h_hi) = extremes(&smp.h);
    // Rounding can leave `max` just below `rms` when all residuals are equal.
    let max = max.max(rms);
    let vals = [a, b, c, e, rms, max, s_lo, s_hi, h_lo, h_hi];
    if !vals.iter().all(|v| v.is_finite()) {
        return Err(PlaneError::NotFinite);
    }
    let count = |n: usize| u16::try_from(n).map_err(|_| PlaneError::NotFinite);
    // `+ 0.0` turns -0.0 into 0.0.
    Ok(EdgeFit {
        fit: Fit {
            a_ps: a + 0.0,
            b_ps: b + 0.0,
            c: c + 0.0,
            e_ps: e + 0.0,
            rms_ps: rms + 0.0,
            max_ps: max + 0.0,
            samples: count(smp.y.len())?,
            clamped: count(smp.clamped)?,
            slew_lo_ps: s_lo + 0.0,
            slew_hi_ps: s_hi + 0.0,
            gain_lo: h_lo + 0.0,
            gain_hi: h_hi + 0.0,
            log_term: t.ln,
        },
        guard,
        one_load: !t.h,
        few_slews,
        neg_b: b < -TOL,
        // A few three-state enable arcs have tables that fall with slew. The fit keeps that
        // shape and reports it here.
        neg_c: c < -TOL && !t.ln,
    })
}

/// Fits `s_out = f + g*h + k*s_in` to the transition samples. The input-slew column is left out
/// (`k = 0`) when the samples have fewer than two distinct input slews, as for a table without
/// a slew axis, and the gain column likewise. `None` for a non-finite result.
#[allow(
    clippy::many_single_char_names,
    reason = "a, b, c, e, f, g, h, k, v, x, y are the names of the formulas"
)]
fn fit_slew(smp: &Samples, with_k: bool) -> Option<SlewFit> {
    let h = distinct(&smp.h) >= 2;
    let s = with_k && distinct(&smp.s) >= 2;
    let mut cols = vec![vec![1.0; smp.y.len()]];
    if h {
        cols.push(smp.h.clone());
    }
    if s {
        cols.push(smp.s.clone());
    }
    let x = lsq(&cols, &smp.y)?;
    let f = x[0];
    let g = if h { x[1] } else { 0.0 };
    let k = if s { x[cols.len() - 1] } else { 0.0 };
    let mut sr = 0.0;
    for ((hh, ss), y) in smp.h.iter().zip(&smp.s).zip(&smp.y) {
        let r = y - (f + g * hh + k * ss);
        sr += r * r;
    }
    #[allow(
        clippy::cast_precision_loss,
        reason = "sample counts are far below 2^52"
    )]
    let rms = (sr / smp.y.len() as f64).sqrt();
    [f, g, k, rms]
        .iter()
        .all(|v| v.is_finite())
        .then_some(SlewFit {
            f_ps: f + 0.0,
            g_ps: g + 0.0,
            k: k + 0.0,
            rms_ps: rms + 0.0,
        })
}

fn is_fitted_kind(k: ArcKind) -> bool {
    matches!(
        k,
        ArcKind::Combinational
            | ArcKind::RisingEdge
            | ArcKind::FallingEdge
            | ArcKind::ThreeStateEnable
            | ArcKind::ThreeStateDisable
            | ArcKind::Clear
            | ArcKind::Preset
    )
}

/// Whether `arc` has the tables a delay fit needs.
fn has_delay_tables(arc: &TimingArc) -> bool {
    is_fitted_kind(arc.kind) && arc.tables.cell_rise.is_some() && arc.tables.cell_fall.is_some()
}

/// The median of `v`: the middle value, or the mean of the two middle values.
fn median(mut v: Vec<f64>) -> Option<f64> {
    v.sort_by(f64::total_cmp);
    let n = v.len();
    match n {
        0 => None,
        _ if n % 2 == 1 => Some(v[n / 2]),
        _ => Some(f64::midpoint(v[n / 2 - 1], v[n / 2])),
    }
}

/// The input pin and output pin indexes of a one-input inverter without a three-state pin.
fn inverter_pins(m: &Master) -> Option<(usize, usize)> {
    if m.seq.is_some() || m.pins.iter().any(|p| p.three_state.is_some()) {
        return None;
    }
    let mut ins = Vec::new();
    let mut outs = Vec::new();
    for (i, p) in m.pins.iter().enumerate() {
        if !matches!(p.use_, PinUse::Signal | PinUse::Clock) {
            continue;
        }
        match p.direction {
            PinDirection::Input => ins.push(i),
            PinDirection::Output => outs.push(i),
            PinDirection::Inout | PinDirection::Internal => return None,
        }
    }
    let (&[i], &[o]) = (ins.as_slice(), outs.as_slice()) else {
        return None;
    };
    match &m.pins[o].function {
        Some(Function::TruthTable { vars, bits })
            if vars.as_slice() == [FnVar::Pin(u16::try_from(i).ok()?)] && bits & 0b11 == 0b01 =>
        {
            Some((i, o))
        }
        _ => None,
    }
}

/// The FO4 fixed point of `inv`, or `None` when it has no usable transition tables.
/// `Some(Err)` when the iteration does not converge.
fn fo4(inv: &Master, i: usize, o: usize) -> Option<Result<f64, f64>> {
    let c_in = inv.pins[i].cap_ff;
    let arc = inv.arcs.iter().find(|a| {
        a.kind == ArcKind::Combinational
            && usize::from(a.from) == i
            && usize::from(a.to) == o
            && a.tables.rise_transition.is_some()
            && a.tables.fall_transition.is_some()
    })?;
    let rise = Grid::new(arc.tables.rise_transition.as_ref()?)?;
    let fall = Grid::new(arc.tables.fall_transition.as_ref()?)?;
    // Both transition tables need a slew axis.
    let (Some(rise_slews), Some(_)) = (rise.slews, fall.slews) else {
        return None;
    };
    let mut s = median(rise_slews.to_vec())?;
    let load = 4.0 * c_in;
    for _ in 0..20 {
        let next = f64::midpoint(rise.lookup(s, load).value, fall.lookup(s, load).value);
        let done = (next - s).abs() < 1e-6;
        s = next;
        if done {
            return Some(Ok(s));
        }
    }
    Some(Err(s))
}

/// Whether any delay table of `lib` has an input-slew axis.
fn has_slew_axis(lib: &Library) -> bool {
    lib.masters
        .iter()
        .flat_map(|m| &m.arcs)
        .filter(|a| is_fitted_kind(a.kind))
        .flat_map(|a| [&a.tables.cell_rise, &a.tables.cell_fall])
        .flatten()
        .any(|t| Grid::new(t).is_some_and(|g| g.slews.is_some()))
}

/// Finds the reference slew of `lib`. See the module comment.
///
/// # Errors
///
/// `LB0032` when the FO4 iteration does not converge, when no delay table has an input-slew
/// axis for the median fallback, or when the slew found is not a finite positive number.
pub(crate) fn reference_slew_ps(lib: &Library) -> Result<RefSlew, Diagnostic> {
    let r = find_reference(lib)?;
    if r.ps.is_finite() && r.ps > 0.0 {
        Ok(r)
    } else {
        Err(Diagnostic::new(
            LB0032,
            format!(
                "the reference slew is {} ps, it must be finite and positive ({})",
                r.ps,
                match &r.source {
                    RefSlewSource::Fo4Inverter { master } => format!("FO4 slew of {master}"),
                    RefSlewSource::MedianSlewRow => "median input-slew table value".to_owned(),
                }
            ),
        ))
    }
}

fn find_reference(lib: &Library) -> Result<RefSlew, Diagnostic> {
    let smallest = lib
        .masters
        .iter()
        .filter_map(|m| {
            let (i, o) = inverter_pins(m)?;
            (m.pins[i].cap_ff > 0.0).then_some((m, i, o))
        })
        .min_by(|(a, i, _), (b, j, _)| {
            a.pins[*i]
                .cap_ff
                .total_cmp(&b.pins[*j].cap_ff)
                .then(
                    a.area_um2
                        .unwrap_or(f64::INFINITY)
                        .total_cmp(&b.area_um2.unwrap_or(f64::INFINITY)),
                )
                .then_with(|| a.name.cmp(&b.name))
        });
    if let Some((m, i, o)) = smallest {
        match fo4(m, i, o) {
            Some(Ok(ps)) => {
                return Ok(RefSlew {
                    ps,
                    source: RefSlewSource::Fo4Inverter {
                        master: m.name.clone(),
                    },
                });
            }
            Some(Err(last)) => {
                return Err(Diagnostic::new(
                    LB0032,
                    format!(
                        "the FO4 slew of {} does not converge in 20 iterations (last value {last} ps)",
                        m.name
                    ),
                ));
            }
            None => {}
        }
    }
    let mut all = Vec::new();
    for a in lib
        .masters
        .iter()
        .flat_map(|m| &m.arcs)
        .filter(|a| is_fitted_kind(a.kind))
    {
        for t in [&a.tables.cell_rise, &a.tables.cell_fall]
            .into_iter()
            .flatten()
        {
            if let Some(s) = Grid::new(t).and_then(|g| g.slews) {
                all.extend_from_slice(s);
            }
        }
    }
    median(all)
        .map(|ps| RefSlew {
            ps,
            source: RefSlewSource::MedianSlewRow,
        })
        .ok_or_else(|| {
            Diagnostic::new(
                LB0032,
                "no delay table has an input-slew axis, so there is no reference slew",
            )
        })
}

/// Names an arc in a message.
struct Name<'a> {
    cell: &'a str,
    from: &'a str,
    to: &'a str,
}

impl std::fmt::Display for Name<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "cell {}, arc {} -> {}", self.cell, self.from, self.to)
    }
}

/// Reports an arc without a fit (note `LB0027`, folded per reason).
fn no_fit(ctx: &mut Ctx, key: &str, why: &str, name: &Name<'_>) {
    ctx.fold(
        LB0027,
        key,
        &format!("no delay fit ({name}, first of its kind): {why}"),
        None,
    );
}

/// The knobs and the sampled slews (multiples of the reference slew) a fit runs with.
struct Setup<'a> {
    knobs: &'a FitKnobs,
    slews: Vec<f64>,
}

/// A message that names the first arc of its kind.
fn first(name: &Name<'_>, what: &str) -> String {
    format!("{what} ({name}, first of its kind)")
}

/// Reports what an edge fit did that is not the plain case.
fn report_plane(ef: &EdgeFit, edge: &str, name: &Name<'_>, ctx: &mut Ctx) {
    if ef.one_load {
        ctx.fold(
            LB0009,
            &format!("fit one load point {edge}"),
            &first(name, &format!(
                "delay fit is degenerate: cell_{edge} has fewer than 2 distinct sampled loads, so the slope is 0"
            )),
            None,
        );
    }
    if ef.few_slews {
        ctx.fold(
            LB0036,
            "few slews",
            &first(name, &format!(
                "delay fit has no slew terms or no log term: cell_{edge} has too few distinct sampled slews"
            )),
            None,
        );
    }
    if ef.guard {
        ctx.fold(
            LB0033,
            "guard",
            &first(name, &format!(
                "delay of cell_{edge} falls with slew inside the table range: refitted without the log term"
            )),
            None,
        );
    }
    if ef.neg_b {
        ctx.fold(
            LB0034,
            "negative gain slope",
            &first(
                name,
                &format!("delay fit of cell_{edge} has a negative slope in gain"),
            ),
            None,
        );
    }
    if ef.neg_c {
        ctx.fold(
            LB0034,
            "negative slew slope",
            &first(
                name,
                &format!("delay fit of cell_{edge} has a negative slope in slew"),
            ),
            None,
        );
    }
}

/// Fits one output edge: the delay plane and, with a transition table, the output slew line.
fn fit_edge(
    edge: &str,
    delay: &Table,
    trans: Option<&Table>,
    c_in_ff: f64,
    su: &Setup<'_>,
    name: &Name<'_>,
    ctx: &mut Ctx,
) -> Option<(Fit, Option<SlewFit>, bool)> {
    let fit = Grid::new(delay).map(|g| {
        let smp = sample(&g, c_in_ff, &su.slews, su.knobs);
        fit_plane(&g, &smp, su.knobs)
    });
    let ef = match fit {
        Some(Ok(ef)) => ef,
        Some(Err(PlaneError::Singular)) => {
            ctx.fold(
                LB0009,
                "fit singular",
                &format!(
                    "no delay fit ({name}, first of its kind): the least squares problem is singular"
                ),
                None,
            );
            return None;
        }
        Some(Err(PlaneError::NotFinite)) => {
            ctx.fold(
                LB0007,
                "fit not finite",
                &format!("no delay fit ({name}, first of its kind): a result is not finite"),
                None,
            );
            return None;
        }
        None => {
            ctx.fold(
                LB0015,
                "fit malformed table",
                &format!(
                    "no delay fit ({name}, first of its kind): cell_{edge} is malformed (an axis is empty or the value count is wrong)"
                ),
                None,
            );
            return None;
        }
    };
    report_plane(&ef, edge, name, ctx);
    let slew = match trans.map(Grid::new) {
        None => {
            ctx.fold(
                LB0035,
                &format!("no {edge}_transition"),
                &first(
                    name,
                    &format!("no output slew fit: the arc has no {edge}_transition table"),
                ),
                None,
            );
            None
        }
        Some(None) => {
            ctx.fold(
                LB0035,
                &format!("bad {edge}_transition"),
                &first(
                    name,
                    &format!(
                        "no output slew fit: {edge}_transition is constant or has no load axis"
                    ),
                ),
                None,
            );
            None
        }
        Some(Some(g)) => {
            let smp = sample(&g, c_in_ff, &su.slews, su.knobs);
            let mut s = fit_slew(&smp, true);
            // A slew that falls as the input slew rises is not the table's meaning: the fit
            // is made again without the input-slew column.
            if s.as_ref().is_some_and(|f| f.k < -TOL) {
                ctx.fold(
                    LB0129,
                    "negative input-slew term",
                    &first(
                        name,
                        &format!("output slew fit of {edge}_transition has a negative input-slew term: refitted without it"),
                    ),
                    None,
                );
                s = fit_slew(&smp, false);
            }
            if s.is_none() {
                ctx.fold(
                    LB0007,
                    "slew fit not finite",
                    &first(name, "no output slew fit: a result is not finite"),
                    None,
                );
            }
            s
        }
    };
    Some((ef.fit, slew, ef.guard))
}

/// Fits one arc. `None` for the no-fit outcomes in the module comment; each reports why,
/// except an arc kind that is never fitted.
fn fit_arc(
    arc: &TimingArc,
    c_in_ff: f64,
    su: &Setup<'_>,
    name: &Name<'_>,
    stats: &mut Stats,
    ctx: &mut Ctx,
) -> Option<FittedDelay> {
    if !is_fitted_kind(arc.kind) {
        return None;
    }
    let (rise_t, fall_t) = (arc.tables.cell_rise.as_ref(), arc.tables.cell_fall.as_ref());
    if rise_t.is_none() && fall_t.is_none() {
        no_fit(
            ctx,
            "no tables",
            "the arc has neither cell_rise nor cell_fall",
            name,
        );
        return None;
    }
    if rise_t.is_some_and(|t| loads(t).is_none()) || fall_t.is_some_and(|t| loads(t).is_none()) {
        no_fit(
            ctx,
            "no load axis",
            "a delay table is constant or does not have exactly one load axis",
            name,
        );
        return None;
    }
    if !tables_usable(arc, name, ctx) {
        return None;
    }
    if c_in_ff.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
        ctx.fold(
            LB0010,
            "fit input cap",
            &format!(
                "no delay fit ({name}, first of its kind): the input pin has no capacitance or zero capacitance"
            ),
            None,
        );
        return None;
    }
    let mut one = |edge: &str, delay: Option<&Table>, trans: Option<&Table>| match delay {
        Some(t) => fit_edge(edge, t, trans, c_in_ff, su, name, ctx)
            .map(|(fit, slew, guard)| (Some(fit), slew, guard)),
        None => Some((None, None, false)),
    };
    let (rise, rise_slew, rise_guard) = one("rise", rise_t, arc.tables.rise_transition.as_ref())?;
    let (fall, fall_slew, fall_guard) = one("fall", fall_t, arc.tables.fall_transition.as_ref())?;
    for (fit, guard) in [(&rise, rise_guard), (&fall, fall_guard)] {
        if let Some(fit) = fit {
            stats.add(fit, guard);
        }
    }
    Some(FittedDelay {
        rise,
        fall,
        rise_slew,
        fall_slew,
    })
}

/// What is wrong with the numbers of a table, if anything.
enum TableProblem {
    /// An axis point or a value is NaN or infinite.
    NotFinite,
    /// An axis point or a value is above `MAX_TABLE_VALUE` in magnitude.
    TooLarge,
    /// Every value is exactly zero.
    AllZero,
}

fn table_problem(t: &Table) -> Option<TableProblem> {
    let nums = || t.index_1.iter().chain(&t.index_2).chain(&t.values);
    if nums().any(|v| !v.is_finite()) {
        Some(TableProblem::NotFinite)
    } else if nums().any(|v| v.abs() > MAX_TABLE_VALUE) {
        Some(TableProblem::TooLarge)
    } else if !t.values.is_empty() && t.values.iter().all(|v| *v == 0.0) {
        Some(TableProblem::AllZero)
    } else {
        None
    }
}

/// Checks the numbers of the delay and transition tables of `arc`. Reports why and returns
/// false when a fit must not be made: a value that is not finite (`LB0007`), a value out of
/// range (`LB0030`) or a delay table that is all zero (`LB0027`).
fn tables_usable(arc: &TimingArc, name: &Name<'_>, ctx: &mut Ctx) -> bool {
    let t = &arc.tables;
    let all = [
        ("cell_rise", &t.cell_rise, true),
        ("cell_fall", &t.cell_fall, true),
        ("rise_transition", &t.rise_transition, false),
        ("fall_transition", &t.fall_transition, false),
    ];
    for (which, table, is_delay) in all {
        let Some(table) = table else { continue };
        match table_problem(table) {
            Some(TableProblem::NotFinite) => {
                ctx.fold(
                    LB0007,
                    &format!("table not finite {which}"),
                    &first(
                        name,
                        &format!("no delay fit: {which} has a value that is not finite"),
                    ),
                    None,
                );
                return false;
            }
            Some(TableProblem::TooLarge) => {
                ctx.fold(
                    LB0030,
                    &format!("table too large {which}"),
                    &first(
                        name,
                        &format!(
                            "no delay fit: {which} has a value above {MAX_TABLE_VALUE:e} in magnitude"
                        ),
                    ),
                    None,
                );
                return false;
            }
            Some(TableProblem::AllZero) if is_delay => {
                no_fit(
                    ctx,
                    &format!("zero table {which}"),
                    &format!("{which} is all zero"),
                    name,
                );
                return false;
            }
            _ => {}
        }
    }
    true
}

/// How well the delay fits of a build match their tables. One entry per fitted arc edge.
///
/// The fit error of an edge is the root mean square (`rms_ps`) and the largest (`max_ps`)
/// residual over its samples, in ps.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FitSummary {
    /// The number of fitted arc edges (two per fitted arc).
    pub edges: usize,
    /// The median of `rms_ps` over the edges, in ps. Zero when there is no edge.
    pub rms_median_ps: f64,
    /// The 90th percentile of `rms_ps` (nearest rank), in ps.
    pub rms_p90_ps: f64,
    /// The largest `rms_ps`, in ps.
    pub rms_max_ps: f64,
    /// The share of edges with `max_ps <= 5.0`, between 0 and 1.
    pub share_max_within_5ps: f64,
    /// The number of edges the guard refitted without the log term (`LB0033`).
    pub guard_refits: usize,
}

/// The `max_ps` limit of [`FitSummary::share_max_within_5ps`].
const MAX_WITHIN_PS: f64 = 5.0;

/// Collects the quality of every fitted edge.
#[derive(Default)]
struct Stats {
    rms: Vec<f64>,
    within: usize,
    guard: usize,
}

impl Stats {
    fn add(&mut self, fit: &Fit, guard: bool) {
        self.rms.push(fit.rms_ps);
        self.within += usize::from(fit.max_ps <= MAX_WITHIN_PS);
        self.guard += usize::from(guard);
    }

    fn summary(mut self) -> FitSummary {
        let n = self.rms.len();
        if n == 0 {
            return FitSummary::default();
        }
        self.rms.sort_by(f64::total_cmp);
        // Nearest rank: the smallest value with at least 90 % of the values at or below it.
        let p90 = self.rms[(n * 9).div_ceil(10) - 1];
        #[allow(clippy::cast_precision_loss, reason = "edge counts are far below 2^52")]
        let share = self.within as f64 / n as f64;
        FitSummary {
            edges: n,
            rms_median_ps: median(self.rms.clone()).unwrap_or(0.0),
            rms_p90_ps: p90,
            rms_max_ps: self.rms[n - 1],
            share_max_within_5ps: share,
            guard_refits: self.guard,
        }
    }
}

impl FitSummary {
    /// The note of the summary (`LB0043`).
    fn note(&self) -> Diagnostic {
        let msg = format!(
            "fit quality: {} edges; rms median {:.2} ps, p90 {:.2} ps, max {:.2} ps; {:.1} % of edges have a largest error of at most {MAX_WITHIN_PS} ps; {} guard refits",
            self.edges,
            self.rms_median_ps,
            self.rms_p90_ps,
            self.rms_max_ps,
            100.0 * self.share_max_within_5ps,
            self.guard_refits
        );
        Diagnostic::new(LB0043, msg).with_payload(serde_json::json!({
            "edges": self.edges,
            "rms_median_ps": self.rms_median_ps,
            "rms_p90_ps": self.rms_p90_ps,
            "rms_max_ps": self.rms_max_ps,
            "share_max_within_5ps": self.share_max_within_5ps,
            "guard_refits": self.guard_refits,
        }))
    }
}

/// Sets `lib.ref_slew` and `arc.fit` for every arc of `lib`. See the module comment for the
/// outcomes.
///
/// `C_in` is the `Master::gain_cap_ff` of the arc's `from` pin. An out-of-range `from` is `LB0025`. A
/// library without any arc that has both delay tables needs no reference slew; its
/// `ref_slew` is `None`.
pub(crate) fn apply(lib: &mut Library, knobs: &FitKnobs, ctx: &mut Ctx) -> FitSummary {
    let needs_ref = lib
        .masters
        .iter()
        .flat_map(|m| &m.arcs)
        .any(has_delay_tables)
        && has_slew_axis(lib);
    let s_ref = if needs_ref {
        match reference_slew_ps(lib) {
            Ok(r) => {
                if r.source == RefSlewSource::MedianSlewRow {
                    ctx.emit(
                        LB0031,
                        format!(
                            "the smallest inverter is missing or has no usable transition tables: the reference slew is the median input-slew table value, {} ps",
                            r.ps
                        ),
                        None,
                    );
                }
                let ps = r.ps;
                lib.ref_slew = Some(r);
                ps
            }
            Err(d) => {
                ctx.push(d);
                return FitSummary::default();
            }
        }
    } else {
        lib.ref_slew = None;
        // No delay table has a slew axis (or no arc has delay tables), so the slew samples do
        // not change any value.
        1.0
    };
    let su = Setup {
        knobs,
        slews: knobs.slews(s_ref),
    };
    let mut stats = Stats::default();
    for m in &mut lib.masters {
        let caps: Vec<f64> = (0..m.pins.len())
            .map(|i| u16::try_from(i).map_or(0.0, |i| m.gain_cap_ff(i)))
            .collect();
        let pins: Vec<(String, f64)> = m
            .pins
            .iter()
            .zip(caps)
            .map(|(p, c)| (p.name.clone(), c))
            .collect();
        for arc in &mut m.arcs {
            let name_of = |i: u16| pins.get(usize::from(i)).map_or("?", |p| p.0.as_str());
            let name = Name {
                cell: &m.name,
                from: name_of(arc.from),
                to: name_of(arc.to),
            };
            let Some((_, c_in)) = pins.get(usize::from(arc.from)) else {
                ctx.emit(
                    LB0025,
                    format!(
                        "{name}: the arc's source pin index {} is out of range",
                        arc.from
                    ),
                    None,
                );
                arc.fit = None;
                continue;
            };
            if *c_in <= 0.0
                && m.pins
                    .get(usize::from(arc.from))
                    .is_some_and(|p| p.direction == PinDirection::Output)
                && is_fitted_kind(arc.kind)
            {
                ctx.fold(
                    LB0083,
                    "",
                    &format!("no delay fit ({name}): the arc starts at an output pin and the cell has no input with capacitance"),
                    None,
                );
                arc.fit = None;
                continue;
            }
            arc.fit = fit_arc(arc, *c_in, &su, &name, &mut stats, ctx).map(Arc::new);
        }
    }
    let summary = stats.summary();
    if summary.edges > 0 {
        ctx.push(summary.note());
    }
    summary
}

#[cfg(test)]
mod tests {
    use craft_api::diag::{Diagnostic, Severity};
    use craft_db::library::{ArcKind, Nldm, Sense};

    use super::*;

    const S_REF: f64 = 50.0;

    fn table(slews: &[f64], loads: &[f64], f: impl Fn(f64, f64) -> f64) -> Table {
        let mut values = Vec::new();
        for s in slews {
            for l in loads {
                values.push(f(*s, *l));
            }
        }
        Table {
            var_1: Some(TableVar::InputSlewPs),
            index_1: slews.to_vec(),
            var_2: Some(TableVar::LoadFf),
            index_2: loads.to_vec(),
            values,
        }
    }

    /// A table whose axes are exactly the sample points, so interpolation is exact.
    fn on_samples(c_in: f64, f: impl Fn(f64, f64) -> f64) -> Table {
        let k = FitKnobs::default();
        let loads: Vec<f64> = (0..k.gain_samples).map(|i| k.gain(i) * c_in).collect();
        table(&k.slews(S_REF), &loads, |s, l| f(l / c_in, s))
    }

    fn near_rel(x: f64, y: f64) -> bool {
        (x - y).abs() <= 1e-9 * y.abs().max(1.0)
    }

    fn arc_with(rise: Table, fall: Table) -> TimingArc {
        TimingArc {
            from: 0,
            to: 1,
            kind: ArcKind::Combinational,
            sense: Sense::Negative,
            when: None,
            tables: Arc::new(Nldm {
                cell_rise: Some(rise),
                cell_fall: Some(fall),
                ..Nldm::default()
            }),
            fit: None,
            sdf: None,
        }
    }

    fn run_with(
        arc: &TimingArc,
        c_in: f64,
        knobs: &FitKnobs,
    ) -> (Option<FittedDelay>, Vec<Diagnostic>) {
        let mut ctx = Ctx::new();
        let name = Name {
            cell: "c",
            from: "A",
            to: "Y",
        };
        let su = Setup {
            knobs,
            slews: knobs.slews(S_REF),
        };
        let f = fit_arc(arc, c_in, &su, &name, &mut Stats::default(), &mut ctx);
        (f, ctx.finish())
    }

    fn run(arc: &TimingArc, c_in: f64) -> (Option<FittedDelay>, Vec<Diagnostic>) {
        run_with(arc, c_in, &FitKnobs::default())
    }

    fn codes(d: &[Diagnostic]) -> Vec<&str> {
        d.iter().map(|d| d.code().as_str()).collect()
    }

    fn plane(h: f64, s: f64) -> f64 {
        10.0 + 3.0 * h + 0.2 * s + 5.0 * libm::log(s)
    }

    fn constant() -> Table {
        Table {
            var_1: None,
            index_1: vec![],
            var_2: None,
            index_2: vec![],
            values: vec![5.0],
        }
    }

    fn lib_of(masters: Vec<Master>) -> Library {
        Library {
            fixed_mask: false,
            mask_shift: Vec::new(),
            rcx_rules: None,
            rc_model: None,
            extra: craft_db::library::LibraryExtra::default(),
            route: craft_db::library::RouteRules::default(),
            name: "t".into(),
            dbu_per_micron: 1000,
            manufacturing_grid: 1,
            delay: craft_db::library::DelayKind::Liberty,
            ref_slew: None,
            thresholds: craft_db::library::Thresholds::default(),
            design_rules: craft_db::library::DesignRules::default(),
            wire_loads: craft_db::library::WireLoads::default(),
            nom_voltage_v: None,
            operating_conditions: Vec::new(),
            default_operating_conditions: None,
            source_units: None,
            inputs: vec![],
            layers: vec![],
            sites: vec![],
            masters,
            families: vec![],
            footprints: vec![],
        }
    }

    fn sky130_lib() -> Library {
        lib_of(crate::electrical::tests::sky130().0.clone())
    }

    #[test]
    fn fo4_reference_sky130() {
        let r = reference_slew_ps(&sky130_lib()).unwrap();
        assert!((r.ps - 68.04).abs() < 0.05, "{r:?}");
        assert_eq!(
            r.source,
            RefSlewSource::Fo4Inverter {
                master: "sky130_fd_sc_hd__inv_1".into()
            }
        );
    }

    #[test]
    fn no_inverter_falls_back_to_median_row() {
        let mut lib = sky130_lib();
        lib.masters.retain(|m| !m.name.contains("inv"));
        let r = reference_slew_ps(&lib).unwrap();
        assert_eq!(r.source, RefSlewSource::MedianSlewRow);
        let mut ctx = Ctx::new();
        apply(&mut lib, &FitKnobs::default(), &mut ctx);
        let d = ctx.finish();
        let fallback: Vec<_> = d.iter().filter(|d| d.code().as_str() == "LB0031").collect();
        assert_eq!(fallback.len(), 1, "{d:?}");
        assert_eq!(fallback[0].severity(), Severity::Warning);
        assert_eq!(
            lib.ref_slew.as_ref().unwrap().source,
            RefSlewSource::MedianSlewRow
        );
    }

    #[test]
    fn plane_recovers_exact_model() {
        let t = on_samples(2.0, plane);
        let (f, d) = run(&arc_with(t.clone(), t), 2.0);
        let f = f.unwrap().rise.unwrap();
        assert!(near_rel(f.a_ps, 10.0), "{f:?}");
        assert!(near_rel(f.b_ps, 3.0), "{f:?}");
        assert!(near_rel(f.c, 0.2), "{f:?}");
        assert!(near_rel(f.e_ps, 5.0), "{f:?}");
        assert!(f.rms_ps < 1e-9 && f.max_ps < 1e-9, "{f:?}");
        assert!(f.log_term);
        assert_eq!((f.samples, f.clamped), (144, 0));
        assert!(near_rel(f.slew_lo_ps, 12.5) && near_rel(f.slew_hi_ps, 400.0));
        assert!(near_rel(f.gain_lo, 0.5) && near_rel(f.gain_hi, 4.25));
        // Only the missing transition tables are reported.
        assert_eq!(codes(&d), ["LB0035", "LB0035"]);
    }

    #[test]
    fn monotonic_guard_refits() {
        // The rise delay climbs with slew, then falls steeply above 100 ps.
        let falling = on_samples(2.0, |h, s| {
            10.0 + 3.0 * h
                + if s < 100.0 {
                    s
                } else {
                    100.0 - 0.5 * (s - 100.0)
                }
        });
        let ok = on_samples(2.0, plane);
        let (f, d) = run(&arc_with(falling, ok), 2.0);
        let f = f.unwrap();
        let (rise, fall) = (f.rise.unwrap(), f.fall.unwrap());
        assert!(!rise.log_term && rise.e_ps.to_bits() == 0.0_f64.to_bits());
        assert!(fall.log_term);
        let notes: Vec<_> = d.iter().filter(|d| d.code().as_str() == "LB0033").collect();
        assert_eq!(notes.len(), 1, "{d:?}");
        assert_eq!(notes[0].severity(), Severity::Note);
        assert_eq!(notes[0].payload["count"], 1);
        assert!(notes[0].message.contains("arc A -> Y"));
    }

    #[test]
    fn negative_slopes_warn_and_keep_the_fit() {
        // Delay falls with slew everywhere and with gain.
        let t = on_samples(2.0, |h, s| 500.0 - 2.0 * h - 0.5 * s);
        let (f, d) = run(&arc_with(t.clone(), t), 2.0);
        let f = f.unwrap();
        assert!(
            f.rise.as_ref().unwrap().b_ps < 0.0
                && f.rise.as_ref().unwrap().c < 0.0
                && !f.rise.as_ref().unwrap().log_term
        );
        let warn: Vec<_> = d.iter().filter(|d| d.code().as_str() == "LB0034").collect();
        assert_eq!(warn.len(), 2, "{d:?}");
        assert!(warn.iter().all(|d| d.severity() == Severity::Warning));
    }

    #[test]
    #[allow(clippy::many_single_char_names, reason = "short test names")]
    fn slew_fit_exact() {
        let t = on_samples(2.0, plane);
        let mut a = arc_with(t.clone(), t);
        Arc::make_mut(&mut a.tables).rise_transition = Some(on_samples(2.0, |h, _| 5.0 + 2.0 * h));
        Arc::make_mut(&mut a.tables).fall_transition = Some(on_samples(2.0, |h, _| 1.0 + 0.5 * h));
        let (f, d) = run(&a, 2.0);
        let f = f.unwrap();
        let (r, l) = (f.rise_slew.unwrap(), f.fall_slew.unwrap());
        assert!(
            near_rel(r.f_ps, 5.0) && near_rel(r.g_ps, 2.0) && r.rms_ps < 1e-9,
            "{r:?}"
        );
        assert!(near_rel(l.f_ps, 1.0) && near_rel(l.g_ps, 0.5), "{l:?}");
        assert!((r.slew_ps(3.0, 50.0) - 11.0).abs() < 1e-9 && r.k.abs() < 1e-9);
        assert!(d.is_empty(), "{d:?}");
    }

    /// The output slew depends on the input slew: `s_out = f + g*h + k*s_in` is recovered
    /// exactly from a transition table that is a plane in both (Sakurai and Newton, alpha-power
    /// law: the output transition of a gate follows the input transition).
    #[test]
    #[allow(clippy::many_single_char_names, reason = "short test names")]
    fn slew_fit_has_an_input_slew_term() {
        let t = on_samples(2.0, plane);
        let mut a = arc_with(t.clone(), t);
        Arc::make_mut(&mut a.tables).rise_transition =
            Some(on_samples(2.0, |h, s| 5.0 + 2.0 * h + 0.3 * s));
        Arc::make_mut(&mut a.tables).fall_transition =
            Some(on_samples(2.0, |h, s| 1.0 + 0.5 * h + 0.1 * s));
        let (f, d) = run(&a, 2.0);
        let f = f.unwrap();
        let (r, l) = (f.rise_slew.unwrap(), f.fall_slew.unwrap());
        assert!(
            near_rel(r.f_ps, 5.0) && near_rel(r.g_ps, 2.0) && near_rel(r.k, 0.3) && r.rms_ps < 1e-9,
            "{r:?}"
        );
        assert!(
            near_rel(l.f_ps, 1.0) && near_rel(l.g_ps, 0.5) && near_rel(l.k, 0.1),
            "{l:?}"
        );
        assert!((r.slew_ps(3.0, 40.0) - (5.0 + 6.0 + 12.0)).abs() < 1e-9);
        assert!(d.is_empty(), "{d:?}");
    }

    /// A transition table that falls with the input slew gives `k < 0`: the fit is made again
    /// without the column (`k = 0`, the line in gain) and the note `LB0129` says so.
    #[test]
    #[allow(clippy::many_single_char_names, reason = "short test names")]
    fn a_negative_input_slew_term_is_refitted_without_it() {
        let t = on_samples(2.0, plane);
        let mut a = arc_with(t.clone(), t);
        Arc::make_mut(&mut a.tables).rise_transition =
            Some(on_samples(2.0, |h, s| 50.0 + 2.0 * h - 0.1 * s));
        Arc::make_mut(&mut a.tables).fall_transition =
            Some(on_samples(2.0, |h, s| 50.0 + 2.0 * h + 0.1 * s));
        let (f, d) = run(&a, 2.0);
        let f = f.unwrap();
        let (r, l) = (f.rise_slew.unwrap(), f.fall_slew.unwrap());
        assert!(r.k == 0.0 && near_rel(r.g_ps, 2.0), "{r:?}");
        assert!(near_rel(l.k, 0.1), "{l:?}");
        assert_eq!(codes(&d), ["LB0129"]);
        assert!(d[0].message.contains("rise_transition"), "{}", d[0].message);
        assert!(
            d[0].message.contains("negative input-slew term"),
            "{}",
            d[0].message
        );
        assert_eq!(d[0].code().as_str(), "LB0129");
    }

    #[test]
    fn missing_transition_table_is_a_note() {
        let t = on_samples(2.0, plane);
        let mut a = arc_with(t.clone(), t);
        Arc::make_mut(&mut a.tables).fall_transition = Some(on_samples(2.0, |h, _| h));
        let (f, d) = run(&a, 2.0);
        let f = f.unwrap();
        assert!(f.rise_slew.is_none() && f.fall_slew.is_some());
        assert_eq!(codes(&d), ["LB0035"]);
        assert!(d[0].message.contains("rise_transition"));
    }

    #[test]
    fn clamped_samples_counted() {
        // Loads end at 4 fF, gain 2 for C_in = 2. Gains 2.25 to 4.25 (9 of 16) are clipped.
        // The slews 10 to 1000 ps hold all nine sampled slews.
        let t = table(&[10.0, 100.0, 1000.0], &[1.0, 2.0, 3.0, 4.0], |s, l| {
            20.0 + 3.0 * l + 0.05 * s
        });
        let (f, _) = run(&arc_with(t.clone(), t), 2.0);
        let f = f.unwrap().rise.unwrap();
        assert_eq!(f.samples, 144);
        assert_eq!(f.clamped, 9 * 9);
        assert!(near_rel(f.gain_hi, 2.0), "{f:?}");
    }

    #[test]
    fn single_load_point() {
        let t = table(&[10.0, 20.0, 40.0], &[2.0], |s, _| 10.0 + 0.1 * s);
        let (f, d) = run(&arc_with(t.clone(), t), 2.0);
        let f = f.unwrap();
        assert!(near_rel(f.rise.as_ref().unwrap().b_ps, 0.0));
        assert_eq!(f.rise.as_ref().unwrap().b_ps.to_bits(), 0.0_f64.to_bits());
        assert!(f.rise.as_ref().unwrap().rms_ps < 1e-9);
        let lb9: Vec<_> = d.iter().filter(|d| d.code().as_str() == "LB0009").collect();
        assert_eq!(lb9.len(), 2);
        assert!(lb9[0].message.contains("cell_rise") && lb9[0].message.contains("cell c"));
        assert!(lb9[1].message.contains("cell_fall"));
    }

    #[test]
    fn load_only_table_drops_slew_terms_with_a_note() {
        let t = Table {
            var_1: Some(TableVar::LoadFf),
            index_1: vec![1.0, 2.0, 4.0, 8.0],
            var_2: None,
            index_2: vec![],
            values: vec![10.0, 16.0, 28.0, 52.0],
        };
        let (f, d) = run(&arc_with(t.clone(), t), 2.0);
        let f = f.unwrap().rise.unwrap();
        assert!(f.c == 0.0 && f.e_ps == 0.0 && !f.log_term);
        assert!(
            near_rel(f.b_ps, 6.0 * 2.0) && near_rel(f.a_ps, 4.0),
            "{f:?}"
        );
        assert!(d.iter().any(|d| d.code().as_str() == "LB0036"), "{d:?}");
    }

    #[test]
    fn zero_input_cap() {
        let t = on_samples(2.0, plane);
        let (f, d) = run(&arc_with(t.clone(), t), 0.0);
        assert!(f.is_none());
        assert_eq!(codes(&d), ["LB0010"]);
    }

    #[test]
    fn constant_tables_give_no_fit_and_a_note() {
        let (f, d) = run(&arc_with(constant(), constant()), 2.0);
        assert!(f.is_none());
        assert_eq!(codes(&d), ["LB0027"]);
        assert!(d[0].message.contains("arc A -> Y"));
    }

    #[test]
    fn one_edge_table_gets_a_fit_for_that_edge() {
        let t = on_samples(2.0, plane);
        let both = arc_with(t.clone(), t.clone());
        let (two, _) = run(&both, 2.0);
        let two = two.unwrap();
        // Only cell_fall: the fall edge is fitted, the rise edge is absent.
        let mut a = both.clone();
        Arc::make_mut(&mut a.tables).cell_rise = None;
        let (f, d) = run(&a, 2.0);
        let f = f.unwrap();
        assert!(f.rise.is_none() && f.rise_slew.is_none());
        // The edge is the same fit as in the arc with both tables.
        assert_eq!(f.fall, two.fall);
        assert!(f.fall.as_ref().unwrap().rms_ps < 1e-9);
        // No LB0027; only the missing transition table of the fitted edge is reported.
        assert_eq!(codes(&d), ["LB0035"]);
        assert!(d[0].message.contains("fall_transition"), "{d:?}");
        // Only cell_rise: the other way round.
        let mut a = both;
        Arc::make_mut(&mut a.tables).cell_fall = None;
        let (f, _) = run(&a, 2.0);
        let f = f.unwrap();
        assert!(f.fall.is_none() && f.fall_slew.is_none());
        assert_eq!(f.rise, two.rise);
    }

    #[test]
    fn one_edge_table_counts_one_edge_in_the_stats() {
        let t = on_samples(2.0, plane);
        let mut a = arc_with(t.clone(), t);
        Arc::make_mut(&mut a.tables).cell_fall = None;
        let mut ctx = Ctx::new();
        let name = Name {
            cell: "c",
            from: "A",
            to: "Y",
        };
        let knobs = FitKnobs::default();
        let su = Setup {
            knobs: &knobs,
            slews: knobs.slews(S_REF),
        };
        let mut stats = Stats::default();
        fit_arc(&a, 2.0, &su, &name, &mut stats, &mut ctx).unwrap();
        assert_eq!(stats.rms.len(), 1);
    }

    #[test]
    fn no_delay_table_gives_no_fit_and_a_note() {
        let t = on_samples(2.0, plane);
        let mut a = arc_with(t.clone(), t);
        let tables = Arc::make_mut(&mut a.tables);
        tables.cell_rise = None;
        tables.cell_fall = None;
        let (f, d) = run(&a, 2.0);
        assert!(f.is_none());
        assert_eq!(codes(&d), ["LB0027"]);
        assert!(d[0].message.contains("neither cell_rise nor cell_fall"));
    }

    #[test]
    fn malformed_table_gives_none_and_lb0015() {
        let bad = Table {
            var_1: Some(TableVar::InputSlewPs),
            index_1: vec![1.0],
            var_2: Some(TableVar::LoadFf),
            index_2: vec![],
            values: vec![],
        };
        let (f, d) = run(&arc_with(bad.clone(), bad), 2.0);
        assert!(f.is_none());
        assert!(codes(&d).contains(&"LB0015"));
        assert!(!codes(&d).contains(&"LB0007"));
    }

    /// A table of `on_samples` shape with one value replaced.
    fn with_value(v: f64) -> Table {
        let mut t = on_samples(2.0, plane);
        t.values[5] = v;
        t
    }

    #[test]
    fn huge_table_values_give_a_diagnostic_and_no_fit() {
        for v in [1e30, -1e30, 1e10] {
            let good = on_samples(2.0, plane);
            let (f, d) = run(&arc_with(with_value(v), good), 2.0);
            assert!(f.is_none(), "{v}");
            assert_eq!(codes(&d), ["LB0030"], "{v}");
            assert_eq!(d[0].severity(), Severity::Error);
        }
        // An axis point that is huge is rejected too, and so is a transition table.
        let mut axis = on_samples(2.0, plane);
        axis.index_1[0] = 1e30;
        let (f, d) = run(&arc_with(axis, on_samples(2.0, plane)), 2.0);
        assert!(f.is_none() && codes(&d) == ["LB0030"]);
        let mut a = arc_with(on_samples(2.0, plane), on_samples(2.0, plane));
        Arc::make_mut(&mut a.tables).rise_transition = Some(with_value(1e30));
        let (f, d) = run(&a, 2.0);
        assert!(f.is_none() && codes(&d) == ["LB0030"], "{d:?}");
        // The largest allowed value still fits.
        let (f, d) = run(&arc_with(with_value(1e9), on_samples(2.0, plane)), 2.0);
        assert!(f.is_some(), "{d:?}");
    }

    #[test]
    fn non_finite_table_values_give_a_diagnostic_and_no_fit() {
        for v in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let (f, d) = run(&arc_with(with_value(v), on_samples(2.0, plane)), 2.0);
            assert!(f.is_none(), "{v}");
            assert_eq!(codes(&d), ["LB0007"], "{v}");
            assert_eq!(d[0].severity(), Severity::Error);
        }
        let mut a = arc_with(on_samples(2.0, plane), on_samples(2.0, plane));
        Arc::make_mut(&mut a.tables).fall_transition = Some(with_value(f64::NAN));
        let (f, d) = run(&a, 2.0);
        assert!(f.is_none() && codes(&d) == ["LB0007"], "{d:?}");
    }

    #[test]
    fn all_zero_delay_table_gives_a_note_and_no_fit() {
        let zero = |t: &Table| Table {
            values: vec![0.0; t.values.len()],
            ..t.clone()
        };
        let good = on_samples(2.0, plane);
        let (f, d) = run(&arc_with(zero(&good), good.clone()), 2.0);
        assert!(f.is_none());
        assert_eq!(codes(&d), ["LB0027"]);
        assert_eq!(d[0].severity(), Severity::Note);
        assert!(d[0].message.contains("all zero"), "{}", d[0].message);
        // Negative zero counts as zero.
        let negzero = Table {
            values: vec![-0.0; good.values.len()],
            ..good.clone()
        };
        let (f, d) = run(&arc_with(good.clone(), negzero), 2.0);
        assert!(f.is_none() && codes(&d) == ["LB0027"]);
    }

    #[test]
    fn all_nan_delay_table_gives_no_fit_and_no_zero() {
        let good = on_samples(2.0, plane);
        let nan = Table {
            values: vec![f64::NAN; good.values.len()],
            ..good.clone()
        };
        let (f, d) = run(&arc_with(nan.clone(), nan), 2.0);
        assert!(f.is_none());
        assert_eq!(codes(&d), ["LB0007"]);
    }

    #[test]
    fn summary_statistics() {
        let mut s = Stats::default();
        let fit_with = |rms: f64, max: f64| Fit {
            a_ps: 0.0,
            b_ps: 0.0,
            c: 0.0,
            e_ps: 0.0,
            rms_ps: rms,
            max_ps: max,
            samples: 1,
            clamped: 0,
            slew_lo_ps: 0.0,
            slew_hi_ps: 0.0,
            gain_lo: 0.0,
            gain_hi: 0.0,
            log_term: false,
        };
        assert_eq!(Stats::default().summary(), FitSummary::default());
        // rms 1..=10 ps, max_ps 4.0 for the first four and 6.0 for the rest.
        for i in 1..=10 {
            let max = if i <= 4 { 4.0 } else { 6.0 };
            s.add(&fit_with(f64::from(i), max), i % 5 == 0);
        }
        let sum = s.summary();
        assert_eq!(sum.edges, 10);
        assert_eq!(sum.rms_median_ps, 5.5);
        assert_eq!(sum.rms_p90_ps, 9.0);
        assert_eq!(sum.rms_max_ps, 10.0);
        assert_eq!(sum.share_max_within_5ps, 0.4);
        assert_eq!(sum.guard_refits, 2);
        // The boundary 5.0 counts as within.
        let mut s = Stats::default();
        s.add(&fit_with(1.0, 5.0), false);
        assert_eq!(s.summary().share_max_within_5ps, 1.0);
        let note = sum.note();
        assert_eq!(note.code().as_str(), "LB0043");
        assert_eq!(note.severity(), Severity::Note);
        assert_eq!(note.payload["edges"], 10);
        assert!(note.message.contains("10 edges") && note.message.contains("2 guard refits"));
    }

    #[test]
    fn check_arcs_are_not_fitted() {
        let t = on_samples(2.0, plane);
        let mut a = arc_with(t.clone(), t);
        a.kind = ArcKind::SetupRising;
        let (f, d) = run(&a, 2.0);
        assert!(f.is_none());
        assert_eq!(d.len(), 0);
    }

    #[test]
    fn out_of_range_from_pin_is_an_error() {
        let t = on_samples(2.0, plane);
        let mut m = crate::electrical::tests::sky130().0[0].clone();
        m.arcs.clear();
        let mut a = arc_with(t.clone(), t);
        a.from = 999;
        m.arcs.push(a);
        let mut lib = lib_of(vec![m]);
        let mut ctx = Ctx::new();
        apply(&mut lib, &FitKnobs::default(), &mut ctx);
        let d = ctx.finish();
        assert!(codes(&d).contains(&"LB0025"), "{d:?}");
        assert!(lib.masters[0].arcs[0].fit.is_none());
    }

    #[test]
    fn library_without_delay_tables_has_no_reference() {
        let mut m = crate::electrical::tests::sky130().0[0].clone();
        m.arcs.clear();
        let mut lib = lib_of(vec![m]);
        let mut ctx = Ctx::new();
        apply(&mut lib, &FitKnobs::default(), &mut ctx);
        assert!(lib.ref_slew.is_none());
        assert_eq!(ctx.finish(), []);
    }

    #[test]
    fn guard_at_low_end_and_axis_from_zero() {
        // c + e/s is negative only at the low end of the axis (e < 0).
        let low = on_samples(2.0, |h, s| 20.0 + 3.0 * h + 0.1 * s - 30.0 * libm::log(s));
        let ok = on_samples(2.0, plane);
        let (f, d) = run(&arc_with(low, ok), 2.0);
        let f = f.unwrap();
        assert!(!f.rise.as_ref().unwrap().log_term && f.fall.as_ref().unwrap().log_term);
        assert_eq!(
            d.iter().filter(|d| d.code().as_str() == "LB0033").count(),
            1
        );
        // An axis that starts at 0 must not break the guard: e > 0 stays, no refit.
        let k = FitKnobs::default();
        let mut slews = vec![0.0];
        slews.extend(k.slews(S_REF));
        let loads: Vec<f64> = (0..k.gain_samples).map(|i| k.gain(i) * 2.0).collect();
        let zero = table(&slews, &loads, |s, l| {
            if s == 0.0 { 0.0 } else { plane(l / 2.0, s) }
        });
        let (f, d) = run(&arc_with(zero.clone(), zero), 2.0);
        let f = f.unwrap();
        assert!(
            f.rise.as_ref().unwrap().log_term && f.rise.as_ref().unwrap().rms_ps < 1e-9,
            "{:?}",
            f.rise
        );
        assert!(!d.iter().any(|d| d.code().as_str() == "LB0033"), "{d:?}");
    }

    #[test]
    fn singular_least_squares_is_not_lb0007() {
        assert!(lsq(&[vec![1.0; 4], vec![1.0; 4]], &[1.0, 2.0, 3.0, 4.0]).is_none());
        // Gain and slew samples that are the same vector.
        let t = on_samples(2.0, plane);
        let g = Grid::new(&t).unwrap();
        let v: Vec<f64> = (0..30).map(|i| f64::from(1 + i % 3)).collect();
        let smp = Samples {
            h: v.clone(),
            s: v.clone(),
            y: v,
            clamped: 0,
        };
        let r = fit_plane(&g, &smp, &FitKnobs::default());
        assert!(matches!(r, Err(PlaneError::Singular)));
    }

    fn inverter() -> Master {
        sky130_lib()
            .masters
            .into_iter()
            .find(|m| m.name == "sky130_fd_sc_hd__inv_1")
            .unwrap()
    }

    fn load_only(values: [f64; 4]) -> Table {
        Table {
            var_1: Some(TableVar::LoadFf),
            index_1: vec![1.0, 2.0, 4.0, 8.0],
            var_2: None,
            index_2: vec![],
            values: values.to_vec(),
        }
    }

    #[test]
    #[allow(clippy::many_single_char_names, reason = "short test names")]
    fn library_with_load_only_tables_is_fitted() {
        let mut m = inverter();
        let t = load_only([10.0, 16.0, 28.0, 52.0]);
        let tr = load_only([5.0, 8.0, 14.0, 26.0]);
        m.arcs[0].tables = Arc::new(Nldm {
            cell_rise: Some(t.clone()),
            cell_fall: Some(t),
            rise_transition: Some(tr.clone()),
            fall_transition: Some(tr),
            ..Nldm::default()
        });
        let mut lib = lib_of(vec![m]);
        let mut ctx = Ctx::new();
        apply(&mut lib, &FitKnobs::default(), &mut ctx);
        let d = ctx.finish();
        assert!(lib.ref_slew.is_none());
        assert!(d.iter().all(|d| d.severity() != Severity::Error), "{d:?}");
        assert!(d.iter().any(|d| d.code().as_str() == "LB0036"), "{d:?}");
        let f = lib.masters[0].arcs[0].fit.as_ref().unwrap();
        assert!(
            f.rise.as_ref().unwrap().b_ps > 0.0
                && f.rise.as_ref().unwrap().c == 0.0
                && f.rise.as_ref().unwrap().e_ps == 0.0
        );
        assert!(!f.rise.as_ref().unwrap().log_term && f.rise.as_ref().unwrap().rms_ps < 1e-9);
        assert_eq!(
            (
                f.rise.as_ref().unwrap().slew_lo_ps,
                f.rise.as_ref().unwrap().slew_hi_ps
            ),
            (0.0, 0.0)
        );
        let g = f.rise_slew.as_ref().unwrap();
        assert!(g.g_ps > 0.0);
    }

    #[test]
    fn arc_from_an_output_takes_the_smallest_input_cap_as_its_gain_unit() {
        let mut m = inverter();
        let (i, o) = inverter_pins(&m).unwrap();
        let cap = m.pins[i].cap_ff;
        assert!(cap > 0.0);
        m.arcs[0].from = u16::try_from(o).unwrap();
        m.arcs[0].to = u16::try_from(i).unwrap();
        let mut lib = lib_of(vec![m]);
        apply(&mut lib, &FitKnobs::default(), &mut Ctx::new());
        assert!(lib.masters[0].arcs[0].fit.is_some());
        assert_eq!(
            lib.masters[0]
                .gain_cap_ff(u16::try_from(o).unwrap())
                .to_bits(),
            cap.to_bits()
        );
    }

    #[test]
    fn arc_from_an_output_in_a_cell_without_input_cap_is_lb0083() {
        let mut m = inverter();
        let (i, o) = inverter_pins(&m).unwrap();
        m.pins[i].cap_ff = 0.0;
        m.arcs[0].from = u16::try_from(o).unwrap();
        m.arcs[0].to = u16::try_from(i).unwrap();
        let mut lib = lib_of(vec![m]);
        let mut ctx = Ctx::new();
        apply(&mut lib, &FitKnobs::default(), &mut ctx);
        let d = ctx.finish();
        let d: Vec<_> = d.iter().filter(|d| d.code().as_str() == "LB0083").collect();
        assert_eq!(d.len(), 1);
        assert!(d[0].message.contains("inv_1"), "{}", d[0].message);
        assert_eq!(d[0].severity(), Severity::Warning);
        assert!(lib.masters[0].arcs[0].fit.is_none());
    }

    #[test]
    fn fo4_without_convergence_is_lb0032() {
        let mut m = inverter();
        // A transition that falls with slew with slope almost -1: the iteration crawls.
        let tr = table(&[10.0, 200.0], &[1.0, 100.0], |s, _| 200.0 - s);
        Arc::make_mut(&mut m.arcs[0].tables).rise_transition = Some(tr.clone());
        Arc::make_mut(&mut m.arcs[0].tables).fall_transition = Some(tr);
        let lib = lib_of(vec![m]);
        let e = reference_slew_ps(&lib).unwrap_err();
        assert_eq!(e.code().as_str(), "LB0032");
        assert!(
            e.message.contains("inv_1") && e.message.contains("converge"),
            "{e:?}"
        );
        let mut lib = lib;
        let mut ctx = Ctx::new();
        apply(&mut lib, &FitKnobs::default(), &mut ctx);
        assert!(ctx.has_errors());
    }

    #[test]
    fn unusable_reference_is_lb0032() {
        // No inverter, and the delay tables' slew axis has a negative median.
        let mut m = inverter();
        for p in &mut m.pins {
            p.function = None;
        }
        let t = table(&[-3.0, -2.0, -1.0], &[1.0, 2.0], |s, l| 10.0 + s + l);
        Arc::make_mut(&mut m.arcs[0].tables).cell_rise = Some(t.clone());
        Arc::make_mut(&mut m.arcs[0].tables).cell_fall = Some(t);
        let lib = lib_of(vec![m]);
        let e = reference_slew_ps(&lib).unwrap_err();
        assert_eq!(e.code().as_str(), "LB0032");
        assert!(e.message.contains("finite and positive"), "{e:?}");
        // No slew axis anywhere and no fallback to take.
        let mut m = inverter();
        for p in &mut m.pins {
            p.function = None;
        }
        let t = load_only([1.0, 2.0, 3.0, 4.0]);
        Arc::make_mut(&mut m.arcs[0].tables).cell_rise = Some(t.clone());
        Arc::make_mut(&mut m.arcs[0].tables).cell_fall = Some(t);
        let e = reference_slew_ps(&lib_of(vec![m])).unwrap_err();
        assert!(
            e.message.contains("no delay table has an input-slew axis"),
            "{e:?}"
        );
    }

    #[test]
    fn knob_bytes_differ_per_knob() {
        let base = FitKnobs::default().canonical_bytes();
        for k in [
            FitKnobs {
                gain_min: 0.75,
                ..FitKnobs::default()
            },
            FitKnobs {
                gain_step: 0.5,
                ..FitKnobs::default()
            },
            FitKnobs {
                gain_samples: 8,
                ..FitKnobs::default()
            },
            FitKnobs {
                slew_lo: 0.5,
                ..FitKnobs::default()
            },
            FitKnobs {
                slew_hi: 9.0,
                ..FitKnobs::default()
            },
            FitKnobs {
                slew_samples: 8,
                ..FitKnobs::default()
            },
            FitKnobs {
                log_term: false,
                ..FitKnobs::default()
            },
        ] {
            assert_ne!(k.canonical_bytes(), base, "{k:?}");
        }
    }

    #[test]
    fn bad_knobs_are_reported() {
        for (k, code) in [
            (
                FitKnobs {
                    gain_min: f64::NAN,
                    ..FitKnobs::default()
                },
                "LB0007",
            ),
            (
                FitKnobs {
                    slew_hi: 0.1,
                    ..FitKnobs::default()
                },
                "LB0030",
            ),
            (
                FitKnobs {
                    gain_samples: 0,
                    ..FitKnobs::default()
                },
                "LB0030",
            ),
            (
                FitKnobs {
                    gain_samples: 70_000,
                    ..FitKnobs::default()
                },
                "LB0029",
            ),
        ] {
            let mut ctx = Ctx::new();
            assert!(!k.check(&mut ctx), "{k:?}");
            assert_eq!(codes(&ctx.finish())[0], code, "{k:?}");
        }
        assert!(FitKnobs::default().check(&mut Ctx::new()));
    }

    #[test]
    fn sky130_fits_are_sane() {
        let mut lib = sky130_lib();
        let mut ctx = Ctx::new();
        apply(&mut lib, &FitKnobs::default(), &mut ctx);
        for m in &lib.masters {
            for a in m.arcs.iter().filter(|a| a.kind == ArcKind::Combinational) {
                let f = a
                    .fit
                    .as_ref()
                    .unwrap_or_else(|| panic!("{} has an unfitted arc", m.name));
                assert!(f.rise_slew.is_some() && f.fall_slew.is_some(), "{}", m.name);
                for e in [f.rise.as_ref().unwrap(), f.fall.as_ref().unwrap()] {
                    assert!(e.b_ps > 0.0, "{}: {e:?}", m.name);
                    assert_eq!(e.samples, 144, "{}", m.name);
                    assert!(e.max_ps >= e.rms_ps);
                }
            }
        }
        let d = ctx.finish();
        let mut got: Vec<&str> = codes(&d);
        got.sort_unstable();
        assert_eq!(got, EXPECTED_SKY130_CODES, "{d:?}");
        // The 42 asynchronous clear and preset arcs with one edge table are fitted: no arc
        // is left without a fit.
        assert!(!d.iter().any(|d| d.code().as_str() == "LB0027"), "{d:?}");
        let mut with_fit = 0;
        let mut one_edge = 0;
        for a in lib.masters.iter().flat_map(|m| &m.arcs) {
            let t = &a.tables;
            let want = usize::from(t.cell_rise.is_some()) + usize::from(t.cell_fall.is_some());
            if want == 0 || !is_fitted_kind(a.kind) {
                continue;
            }
            let f = a.fit.as_ref().expect("an arc with a delay table has a fit");
            let got = usize::from(f.rise.is_some()) + usize::from(f.fall.is_some());
            assert_eq!(got, want);
            assert_eq!(f.rise.is_some(), t.cell_rise.is_some());
            assert_eq!(f.fall.is_some(), t.cell_fall.is_some());
            with_fit += 1;
            one_edge += usize::from(want == 1);
        }
        assert_eq!(one_edge, 42);
        assert!(with_fit > 1300, "{with_fit}");
        // Edges refitted by the guard, and the three-state enable arcs with constant
        // transition tables.
        let count = |c: &str| -> u64 {
            d.iter()
                .filter(|d| d.code().as_str() == c)
                .map(|d| d.payload["count"].as_u64().unwrap())
                .sum()
        };
        assert_eq!(count("LB0033"), 93);
        assert_eq!(count("LB0035"), 26);
        assert_eq!(count("LB0034"), 9);
    }

    const EXPECTED_SKY130_CODES: [&str; 6] =
        ["LB0033", "LB0034", "LB0035", "LB0035", "LB0043", "LB0129"];

    #[test]
    fn sky130_fit_quality() {
        let mut lib = sky130_lib();
        let mut ctx = Ctx::new();
        apply(&mut lib, &FitKnobs::default(), &mut ctx);
        let mut rms = Vec::new();
        let (mut arcs, mut refitted, mut edges) = (0, 0, 0);
        for a in lib.masters.iter().flat_map(|m| &m.arcs) {
            let Some(f) = &a.fit else { continue };
            arcs += 1;
            let edges_of = [&f.rise, &f.fall].map(|e| e.as_ref());
            rms.extend(edges_of.iter().flatten().map(|e| e.rms_ps));
            let n = edges_of.iter().flatten().filter(|e| !e.log_term).count();
            edges += n;
            refitted += usize::from(n > 0);
        }
        let med = median(rms).unwrap();
        eprintln!(
            "sky130: {arcs} fitted arcs, median rms {med:.3} ps, guard refitted {refitted} arcs ({edges} edges)"
        );
        assert!(med < 5.0, "median rms {med}");
    }
}
