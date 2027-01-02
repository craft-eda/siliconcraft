//! Per-arc fits of the NLDM tables as max-monomials, convex in the logarithms.
//!
//! The model of one arc, edge and quantity (delay or output slew) is
//!
//! `v(s, c, x) = max_k exp(w_k0 + w_k1 ln s + w_k2 ln c + w_k3 ln x) - o`
//!
//! with `s` the input slew in ps, `c` the load in fF, `x` the size coordinate of the cell in its
//! group, `w_k1 >= 0` and `w_k2 >= 0` (the value does not fall in the slew or the load, so the
//! slew as a variable that is only bounded from below, and the load as a sum of capacitances,
//! stay consistent) and `o >= 0` a constant that keeps the logarithm defined for a table with
//! values near zero. The logarithm of `v + o` is the maximum of affine functions of
//! `(ln s, ln c, ln x)`, so it is convex: each piece is one monomial, and a constraint
//! `arrival >= arrival_in + piece` is a posynomial one in the sense of geometric programming
//! (Boyd, Kim, Vandenberghe and Hassibi, 2007). The form is the max-affine function of Magnani
//! and Boyd (2009) on the logarithms, the hard-max limit of the softmax-affine functions of
//! Hoburg, Kirschen and Abbeel (2016).
//!
//! Two fits of the same samples:
//!
//! - [`fit_ls`], for an estimate: least squares of the logarithm, by the partition refinement of
//!   Magnani and Boyd (assign each sample to the piece that is highest at it, fit each piece to
//!   its samples, until the assignment stops changing);
//! - [`fit_min`], for a bound: every piece is below every sample (so the maximum is a minorant
//!   of the samples), each piece the solution of the linear program that maximises the sum of its
//!   heights at its own samples ([`crate::lp`]), the assignment refined the same way. A last shift
//!   makes the minorant hold on a finer sampling of every table cell than the fit used.
//!
//! The samples are the nodes of each size's table and points between them (the timer interpolates
//! bilinearly); the shift is the only thing that makes a minorant between sample points exact
//! only up to the finer sampling, which is stated in the invariants of the crate.

use craft_db::library::{Table, TableVar};

use crate::lp::{self, LpError};

/// Pieces of a delay fit.
pub const PIECES_DELAY: usize = 24;
/// Pieces of an output slew fit.
pub const PIECES_SLEW: usize = 24;
/// Subdivisions of a table cell for the samples of a fit.
pub const FIT_SUB: usize = 2;
/// Subdivisions of a table cell for the samples of the least squares fit.
pub const LS_SUB: usize = 6;
/// Rounds of adding the violated check samples to the program of one plane.
const CUT_ROUNDS: usize = 12;
/// The most violated check samples added in a round.
const CUT_ADD: usize = 24;
/// A check sample counts as violated above this height of the plane, in the logarithm.
const CUT_TOL: f64 = 1e-10;
/// Subdivisions of a table cell for the final check that shifts a minorant down.
pub const CHECK_SUB: usize = 15;
/// Rounds of the partition refinement of the minorant.
const MIN_ROUNDS: usize = 5;
/// Rounds of the partition refinement of the least squares fit.
const LS_ROUNDS: usize = 40;
/// The smallest slew and load the logarithm is taken at.
pub const FLOOR: f64 = 1e-6;
/// The part of an earlier value that a table may fall below it and still count as rising.
pub const DIP_REL: f64 = 0.05;
/// The least fall in ps that never ends the rising range.
pub const DIP_ABS: f64 = 2.0;
/// The least value of `v + o` over the samples.
const LEAST: f64 = 1e-3;

/// One sample: the affine coordinates `(1, ln s, ln c, ln x)` and the logarithm of `v + o`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sample {
    /// `(1, ln s, ln c, ln x)`.
    pub a: [f64; 4],
    /// `ln(v + o)`.
    pub t: f64,
}

/// A max-monomial: the pieces `w` and the offset `o`.
#[derive(Clone, Debug, PartialEq)]
pub struct Pieces {
    /// The coefficients of each piece, `(w0, w_s, w_c, w_x)`.
    pub w: Vec<[f64; 4]>,
    /// The offset `o` subtracted from the maximum.
    pub offset: f64,
}

impl Pieces {
    /// `ln(v + o)` at the logarithms `(u, v, y)` of the slew, load and size.
    #[must_use]
    pub fn ln_plus(&self, u: f64, v: f64, y: f64) -> f64 {
        self.w
            .iter()
            .map(|w| w[0] + w[1] * u + w[2] * v + w[3] * y)
            .fold(f64::NEG_INFINITY, f64::max)
    }

    /// The value at slew `s`, load `c` and size coordinate `x` (all positive).
    #[must_use]
    pub fn eval(&self, s: f64, c: f64, x: f64) -> f64 {
        libm::exp(self.ln_plus(
            libm::log(s.max(FLOOR)),
            libm::log(c.max(FLOOR)),
            libm::log(x.max(FLOOR)),
        )) - self.offset
    }
}

/// A table on a grid of input slew and load, `v[j * c.len() + l]` at `(s[j], c[l])`.
#[derive(Clone, Debug, PartialEq)]
pub struct Grid {
    /// The slews in ps, one point when the table has no slew axis.
    pub s: Vec<f64>,
    /// The loads in fF, one point when the table has no load axis.
    pub c: Vec<f64>,
    /// The values, slew major.
    pub v: Vec<f64>,
    /// The table has a slew axis.
    pub has_s: bool,
    /// The table has a load axis.
    pub has_c: bool,
}

impl Grid {
    /// The grid of a table, `None` for an axis that is not an input slew or a load, an axis that
    /// is not positive and increasing, a value that is not finite or a size that does not match.
    #[must_use]
    pub fn of(t: &Table) -> Option<Grid> {
        let ok = |a: &[f64]| {
            a.iter().all(|v| v.is_finite() && *v > 0.0) && a.windows(2).all(|w| w[0] < w[1])
        };
        if !t.values.iter().all(|v| v.is_finite()) {
            return None;
        }
        let one = vec![1.0];
        let g = match (t.var_1, t.var_2) {
            (None, None) if t.values.len() == 1 => Grid {
                s: one.clone(),
                c: one,
                v: t.values.clone(),
                has_s: false,
                has_c: false,
            },
            (Some(TableVar::InputSlewPs), None) if t.values.len() == t.index_1.len() => Grid {
                s: t.index_1.clone(),
                c: one,
                v: t.values.clone(),
                has_s: true,
                has_c: false,
            },
            (Some(TableVar::LoadFf), None) if t.values.len() == t.index_1.len() => Grid {
                s: one,
                c: t.index_1.clone(),
                v: t.values.clone(),
                has_s: false,
                has_c: true,
            },
            (Some(TableVar::InputSlewPs), Some(TableVar::LoadFf))
                if t.values.len() == t.index_1.len() * t.index_2.len() =>
            {
                Grid {
                    s: t.index_1.clone(),
                    c: t.index_2.clone(),
                    v: t.values.clone(),
                    has_s: true,
                    has_c: true,
                }
            }
            (Some(TableVar::LoadFf), Some(TableVar::InputSlewPs))
                if t.values.len() == t.index_1.len() * t.index_2.len() =>
            {
                let (nc, ns) = (t.index_1.len(), t.index_2.len());
                let mut v = vec![0.0; nc * ns];
                for l in 0..nc {
                    for j in 0..ns {
                        v[j * nc + l] = t.values[l * ns + j];
                    }
                }
                Grid {
                    s: t.index_2.clone(),
                    c: t.index_1.clone(),
                    v,
                    has_s: true,
                    has_c: true,
                }
            }
            _ => return None,
        };
        (ok(&g.s) && ok(&g.c) && g.v.len() == g.s.len() * g.c.len()).then_some(g)
    }

    /// The last slew up to which no value in any load column falls below an earlier slew's value
    /// by more than [`DIP_REL`] of it or [`DIP_ABS`] ps (infinite for a table with no slew axis).
    /// A table that falls further is not monotone there: the delay measured between the 50
    /// percent points of input and output can fall, even below zero, at a very slow input. A
    /// fit that does not fall in the slew must stay below the lowest later value.
    #[must_use]
    pub fn rising_up_to(&self) -> f64 {
        if !self.has_s {
            return f64::INFINITY;
        }
        let nc = self.c.len();
        let mut top = self.v[..nc].to_vec();
        for j in 1..self.s.len() {
            for l in 0..nc {
                let v = self.v[j * nc + l];
                if v < top[l] - (DIP_REL * top[l].abs()).max(DIP_ABS) {
                    return self.s[j - 1];
                }
                top[l] = top[l].max(v);
            }
        }
        self.s[self.s.len() - 1]
    }

    /// The greatest load at which the table at slew `s` is at most `v_max` (the last load of the
    /// table when it is never above, the first when it is above at once).
    #[must_use]
    pub fn load_limit(&self, s: f64, v_max: f64) -> f64 {
        let last = self.c[self.c.len() - 1];
        let Some(l) = self.c.iter().position(|&c| self.at(s, c) > v_max) else {
            return last;
        };
        if l == 0 {
            return self.c[0];
        }
        let (mut lo, mut hi) = (self.c[l - 1], self.c[l]);
        for _ in 0..50 {
            let mid = 0.5 * (lo + hi);
            if self.at(s, mid) > v_max {
                hi = mid;
            } else {
                lo = mid;
            }
        }
        lo
    }

    /// The bilinear interpolation at `(s, c)`, both clamped to the grid: a sampler of the fit
    /// range, which never reads outside the fitted region (not the timer's lookup).
    #[must_use]
    pub fn at(&self, s: f64, c: f64) -> f64 {
        let cell = |a: &[f64], p: f64| -> (usize, f64) {
            if a.len() == 1 {
                return (0, 0.0);
            }
            let p = p.clamp(a[0], a[a.len() - 1]);
            let hi = a.partition_point(|&v| v <= p).clamp(1, a.len() - 1);
            (hi - 1, (p - a[hi - 1]) / (a[hi] - a[hi - 1]))
        };
        let (j, fs) = cell(&self.s, s);
        let (l, fc) = cell(&self.c, c);
        let nc = self.c.len();
        let (j1, l1) = ((j + 1).min(self.s.len() - 1), (l + 1).min(nc - 1));
        let v = |j: usize, l: usize| self.v[j * nc + l];
        (1.0 - fs) * ((1.0 - fc) * v(j, l) + fc * v(j, l1))
            + fs * ((1.0 - fc) * v(j1, l) + fc * v(j1, l1))
    }
}

/// The points of an axis with `sub` equal steps in each cell, inside `[lo, hi]`, with `lo` and
/// `hi` themselves when they are inside the axis.
#[must_use]
pub fn axis_points(axis: &[f64], sub: usize, lo: f64, hi: f64) -> Vec<f64> {
    let mut v = Vec::new();
    for w in axis.windows(2) {
        for k in 0..sub {
            v.push(w[0] + (w[1] - w[0]) * k as f64 / sub as f64);
        }
    }
    v.push(axis[axis.len() - 1]);
    let (first, last) = (axis[0], axis[axis.len() - 1]);
    if lo >= first && lo <= last {
        v.push(lo);
    }
    if hi >= first && hi <= last {
        v.push(hi);
    }
    v.retain(|p| *p >= lo && *p <= hi);
    v.sort_by(f64::total_cmp);
    v.dedup();
    v
}

/// One size's table on its grid with the size coordinate.
#[derive(Clone, Debug)]
pub struct SizeTable {
    /// The table.
    pub grid: Grid,
    /// The size coordinate of the cell.
    pub x: f64,
    /// The greatest load of the samples in fF: beyond it the output slew of the cell is over the
    /// transition limit (and, at very large loads, the tables saturate, which no convex fit
    /// follows), so the load is not a point of the model.
    pub c_hi: f64,
}

/// The offset `o` that keeps `v + o` at least `LEAST` (1e-3) over the nodes of all tables in the slew
/// domain `[s_lo, s_hi]`.
#[must_use]
pub fn offset_of(tables: &[SizeTable], s_lo: f64, s_hi: f64) -> f64 {
    let mut least = f64::INFINITY;
    for t in tables {
        let ss = if t.grid.has_s {
            axis_points(&t.grid.s, 1, s_lo, s_hi)
        } else {
            vec![1.0]
        };
        for &s in &ss {
            for &c in t.grid.c.iter().filter(|c| **c <= t.c_hi) {
                least = least.min(t.grid.at(s, c));
            }
        }
    }
    if least >= LEAST { 0.0 } else { LEAST - least }
}

/// The samples of all tables with `sub` steps per cell, slews inside `[s_lo, s_hi]`.
#[must_use]
pub fn samples(tables: &[SizeTable], s_lo: f64, s_hi: f64, sub: usize, offset: f64) -> Vec<Sample> {
    let mut out = Vec::new();
    for t in tables {
        let ss = if t.grid.has_s {
            axis_points(&t.grid.s, sub, s_lo, s_hi)
        } else {
            vec![1.0]
        };
        let cs = if t.grid.has_c {
            axis_points(&t.grid.c, sub, 0.0, t.c_hi)
        } else {
            vec![1.0]
        };
        let y = libm::log(t.x);
        for &s in &ss {
            for &c in &cs {
                let v = t.grid.at(s, c);
                out.push(Sample {
                    a: [1.0, libm::log(s), libm::log(c), y],
                    t: libm::log(v + offset),
                });
            }
        }
    }
    out
}

/// Which of the three logarithms vary over the samples.
fn active(s: &[Sample]) -> [bool; 4] {
    let mut act = [true, false, false, false];
    for (k, a) in act.iter_mut().enumerate().skip(1) {
        let lo = s.iter().map(|p| p.a[k]).fold(f64::INFINITY, f64::min);
        let hi = s.iter().map(|p| p.a[k]).fold(f64::NEG_INFINITY, f64::max);
        *a = hi - lo > 1e-9;
    }
    act
}

fn value(w: &[f64; 4], a: &[f64; 4]) -> f64 {
    w[0] * a[0] + w[1] * a[1] + w[2] * a[2] + w[3] * a[3]
}

fn highest(planes: &[[f64; 4]], a: &[f64; 4]) -> usize {
    let mut best = 0;
    let mut bv = f64::NEG_INFINITY;
    for (k, w) in planes.iter().enumerate() {
        let v = value(w, a);
        if v > bv {
            bv = v;
            best = k;
        }
    }
    best
}

/// Solves `g w = r` for the leading `n` unknowns by Gaussian elimination with partial pivoting.
fn solve(mut g: Vec<Vec<f64>>, mut r: Vec<f64>) -> Option<Vec<f64>> {
    let n = r.len();
    for col in 0..n {
        let p = (col..n).max_by(|&i, &j| g[i][col].abs().total_cmp(&g[j][col].abs()))?;
        if g[p][col].abs() < 1e-14 {
            return None;
        }
        g.swap(col, p);
        r.swap(col, p);
        for i in col + 1..n {
            let f = g[i][col] / g[col][col];
            for k in col..n {
                let v = g[col][k];
                g[i][k] -= f * v;
            }
            r[i] -= f * r[col];
        }
    }
    let mut w = vec![0.0; n];
    for i in (0..n).rev() {
        let s: f64 = (i + 1..n).map(|k| g[i][k] * w[k]).sum();
        w[i] = (r[i] - s) / g[i][i];
    }
    Some(w)
}

/// The bounds of the slopes of a piece of the least squares fit: the slew, the load and the size.
/// A fit on a few samples in which two variables move together would otherwise give steep slopes
/// that are far too large away from them. A piece of the minorant needs no bound (its program
/// keeps it below the data).
const SLOPE_BOUNDS: [(f64, f64); 4] = [
    (f64::NEG_INFINITY, f64::INFINITY),
    (0.0, 2.0),
    (0.0, 1.5),
    (-2.0, 1.0),
];

/// The least squares plane of the samples `idx` with the slopes inside [`SLOPE_BOUNDS`]: a slope
/// outside its bound is fixed at the bound and the rest are fitted again. A small ridge on the
/// slopes, relative to their variance in the samples, keeps a cluster in which a variable hardly
/// varies from a steep slope in it.
fn ls_plane(all: &[Sample], idx: &[usize], act: [bool; 4]) -> [f64; 4] {
    let mut fixed: [Option<f64>; 4] = [None; 4];
    let n_samples = idx.len() as f64;
    let mut mean = [0.0; 4];
    for &p in idx {
        for (k, m) in mean.iter_mut().enumerate() {
            *m += all[p].a[k] / n_samples;
        }
    }
    loop {
        let free: Vec<usize> = (0..4).filter(|&k| act[k] && fixed[k].is_none()).collect();
        let n = free.len();
        let mut g = vec![vec![0.0; n]; n];
        let mut r = vec![0.0; n];
        for &p in idx {
            let s = &all[p];
            let mut t = s.t;
            for k in 0..4 {
                if let Some(v) = fixed[k] {
                    t -= v * s.a[k];
                }
            }
            for (i, &ki) in free.iter().enumerate() {
                r[i] += s.a[ki] * t;
                for (j, &kj) in free.iter().enumerate() {
                    g[i][j] += s.a[ki] * s.a[kj];
                }
            }
        }
        for (i, row) in g.iter_mut().enumerate() {
            let k = free[i];
            let var: f64 = idx.iter().map(|&p| (all[p].a[k] - mean[k]).powi(2)).sum();
            row[i] += if k == 0 { 1e-9 * row[i] } else { 1e-6 * var } + 1e-12;
        }
        let w = solve(g, r).unwrap_or_else(|| vec![0.0; n]);
        // The slope that is the furthest outside its bound is fixed at it.
        let worst = free
            .iter()
            .enumerate()
            .map(|(i, &k)| {
                let (lo, hi) = SLOPE_BOUNDS[k];
                (i, k, (lo - w[i]).max(w[i] - hi))
            })
            .filter(|&(_, _, out)| out > 0.0)
            .max_by(|a, b| a.2.total_cmp(&b.2));
        if let Some((i, k, _)) = worst {
            let (lo, hi) = SLOPE_BOUNDS[k];
            fixed[k] = Some(w[i].clamp(lo, hi));
            continue;
        }
        let mut out = [0.0; 4];
        for (i, &k) in free.iter().enumerate() {
            out[k] = w[i];
        }
        for k in 0..4 {
            if let Some(v) = fixed[k] {
                out[k] = v;
            }
        }
        return out;
    }
}

/// The result of a partition refinement: the planes and the sample indices of each.
type Partition = (Vec<[f64; 4]>, Vec<Vec<usize>>);

/// The linear programs of the minorant: one row per sample, then `-w_s <= 0` and `-w_c <= 0` for
/// the active slew and load.
struct Rows<'a> {
    vars: Vec<usize>,
    a: Vec<f64>,
    t: Vec<f64>,
    /// The samples of the check: a row of one of them is added to a program when its plane is
    /// above it, and the program is solved again.
    dense: &'a [Sample],
}

impl<'a> Rows<'a> {
    fn new(s: &[Sample], dense: &'a [Sample]) -> Rows<'a> {
        let act = active(s);
        let vars: Vec<usize> = (0..4).filter(|&k| act[k]).collect();
        let m = vars.len();
        let mut a = Vec::with_capacity((s.len() + 2) * m);
        let mut t = Vec::with_capacity(s.len() + 2);
        for p in s {
            a.extend(vars.iter().map(|&k| p.a[k]));
            t.push(p.t);
        }
        for (i, &k) in vars.iter().enumerate() {
            if k == 1 || k == 2 {
                a.extend((0..m).map(|j| if j == i { -1.0 } else { 0.0 }));
                t.push(0.0);
            }
        }
        Rows { vars, a, t, dense }
    }

    /// The plane below every sample that maximises the sum of its heights at the samples `cl`.
    fn plane(&self, s: &[Sample], cl: &[usize]) -> Result<[f64; 4], LpError> {
        let m = self.vars.len();
        let mut c = vec![0.0; m];
        for &p in cl {
            for (j, &k) in self.vars.iter().enumerate() {
                c[j] += s[p].a[k];
            }
        }
        let (mut a, mut t) = (self.a.clone(), self.t.clone());
        for _ in 0..CUT_ROUNDS {
            let w = lp::max_below(&a, &t, m, &c)?;
            let mut full = [0.0; 4];
            for (j, &k) in self.vars.iter().enumerate() {
                full[k] = w[j];
            }
            // The check samples that the plane is above, the worst first.
            let mut over: Vec<(f64, usize)> = self
                .dense
                .iter()
                .enumerate()
                .map(|(i, p)| (value(&full, &p.a) - p.t, i))
                .filter(|(v, _)| *v > CUT_TOL)
                .collect();
            if over.is_empty() {
                return Ok(full);
            }
            over.sort_by(|x, y| y.0.total_cmp(&x.0).then(x.1.cmp(&y.1)));
            for &(_, i) in over.iter().take(CUT_ADD) {
                a.extend(self.vars.iter().map(|&k| self.dense[i].a[k]));
                t.push(self.dense[i].t);
            }
        }
        // Not settled: the last plane is lowered over the check samples by the caller's shift.
        let w = lp::max_below(&a, &t, m, &c)?;
        let mut full = [0.0; 4];
        for (j, &k) in self.vars.iter().enumerate() {
            full[k] = w[j];
        }
        Ok(full)
    }
}

/// The samples for which each plane is the highest (empty clusters dropped, with their planes).
fn assign(planes: &[[f64; 4]], s: &[Sample]) -> Partition {
    let mut cl: Vec<Vec<usize>> = vec![Vec::new(); planes.len()];
    for (p, smp) in s.iter().enumerate() {
        cl[highest(planes, &smp.a)].push(p);
    }
    let mut out_planes = Vec::new();
    let mut out_cl = Vec::new();
    for (w, c) in planes.iter().zip(cl) {
        if !c.is_empty() {
            out_planes.push(*w);
            out_cl.push(c);
        }
    }
    (out_planes, out_cl)
}

/// A start for both fits: `k` planes below the samples, added one at a time. The first is the best
/// plane below all samples; each next one is the best plane for the samples that the planes so far
/// leave at least half as far below as the worst one. The result is the partition of the samples
/// by the highest plane.
///
/// # Errors
/// [`LpError`] when a program does not finish.
pub fn start(s: &[Sample], dense: &[Sample], k: usize) -> Result<Partition, LpError> {
    let rows = Rows::new(s, dense);
    let all: Vec<usize> = (0..s.len()).collect();
    let mut planes = vec![rows.plane(s, &all)?];
    while planes.len() < k.max(1) {
        let gaps: Vec<f64> = s
            .iter()
            .map(|p| p.t - value(&planes[highest(&planes, &p.a)], &p.a))
            .collect();
        let worst = gaps.iter().copied().fold(0.0, f64::max);
        if worst < 1e-6 {
            break;
        }
        let cl: Vec<usize> = (0..s.len()).filter(|&p| gaps[p] >= 0.5 * worst).collect();
        planes.push(rows.plane(s, &cl)?);
    }
    Ok(assign(&planes, s))
}

/// Least squares max-affine fit of the logarithms (Magnani and Boyd, 2009) from a start
/// partition: fit each piece to its samples, assign each sample to the piece that is highest at
/// it, until the assignment stops changing. Returns the planes and the samples of each.
#[must_use]
pub fn fit_ls(s: &[Sample], init: &[Vec<usize>]) -> Partition {
    let act = active(s);
    let sse = |planes: &[[f64; 4]]| -> f64 {
        s.iter()
            .map(|p| {
                let d = value(&planes[highest(planes, &p.a)], &p.a) - p.t;
                d * d
            })
            .sum()
    };
    let mut clusters: Vec<Vec<usize>> = init.to_vec();
    let mut planes: Vec<[f64; 4]> = clusters.iter().map(|c| ls_plane(s, c, act)).collect();
    // The refinement does not always go down in the error of the maximum, so the best round
    // is kept.
    let mut best = (sse(&planes), planes.clone(), clusters.clone());
    for _ in 0..LS_ROUNDS {
        let (_, nc) = assign(&planes, s);
        let same = nc == clusters;
        clusters = nc;
        planes = clusters.iter().map(|c| ls_plane(s, c, act)).collect();
        let e = sse(&planes);
        if e < best.0 {
            best = (e, planes.clone(), clusters.clone());
        }
        if same {
            break;
        }
    }
    (best.1, best.2)
}

/// The largest height of the maximum of `planes` above a sample, in the logarithm; at most 0 for
/// a minorant.
#[must_use]
pub fn excess(planes: &[[f64; 4]], s: &[Sample]) -> f64 {
    s.iter()
        .map(|p| value(&planes[highest(planes, &p.a)], &p.a) - p.t)
        .fold(f64::NEG_INFINITY, f64::max)
}

/// The minorant: planes below every sample, each the best below the samples of its cluster, the
/// clusters refined by the highest plane; the round with the least total gap is kept.
///
/// # Errors
/// [`LpError`] when a program does not finish.
pub fn fit_min(
    s: &[Sample],
    dense: &[Sample],
    start: &[Vec<usize>],
) -> Result<Vec<[f64; 4]>, LpError> {
    let rows = Rows::new(s, dense);
    let mut clusters: Vec<Vec<usize>> = start.to_vec();
    let mut best: Option<(f64, Vec<[f64; 4]>)> = None;
    for _ in 0..MIN_ROUNDS {
        clusters.retain(|c| !c.is_empty());
        let mut planes = Vec::with_capacity(clusters.len());
        for cl in &clusters {
            planes.push(rows.plane(s, cl)?);
        }
        let gap: f64 = s
            .iter()
            .map(|p| p.t - value(&planes[highest(&planes, &p.a)], &p.a))
            .sum();
        if best.as_ref().is_none_or(|(g, _)| gap < *g) {
            best = Some((gap, planes.clone()));
        }
        let (_, next) = assign(&planes, s);
        let same = next == clusters;
        clusters = next;
        if same {
            break;
        }
    }
    Ok(best.map(|b| b.1).unwrap_or_default())
}

/// Drops the planes that are the highest at no sample.
#[must_use]
pub fn prune(planes: &[[f64; 4]], s: &[Sample]) -> Vec<[f64; 4]> {
    assign(planes, s).0
}

/// A minorant of the tables: [`fit_min`] on the samples of `FIT_SUB` steps per cell, shifted down
/// until it is below the samples of `CHECK_SUB` steps per cell.
///
/// # Errors
/// [`LpError`] when a program does not finish.
pub fn minorant_of(
    tables: &[SizeTable],
    s_lo: f64,
    s_hi: f64,
    k: usize,
) -> Result<Pieces, LpError> {
    let offset = offset_of(tables, s_lo, s_hi);
    let fit = samples(tables, s_lo, s_hi, FIT_SUB, offset);
    let check = samples(tables, s_lo, s_hi, CHECK_SUB, offset);
    let (_, clusters) = start(&fit, &check, k)?;
    let mut planes = fit_min(&fit, &check, &clusters)?;
    let over = excess(&planes, &check).max(excess(&planes, &fit));
    if over > 0.0 {
        for w in &mut planes {
            w[0] -= over;
        }
    }
    let planes = prune(&planes, &check);
    Ok(Pieces { w: planes, offset })
}

/// The least squares estimate of the tables.
///
/// # Errors
/// [`LpError`] when the start of the partition does not finish.
pub fn estimate_of(
    tables: &[SizeTable],
    s_lo: f64,
    s_hi: f64,
    k: usize,
) -> Result<Pieces, LpError> {
    let offset = offset_of(tables, s_lo, s_hi);
    let fit = samples(tables, s_lo, s_hi, LS_SUB, offset);
    let check = samples(tables, s_lo, s_hi, CHECK_SUB, offset);
    let (_, clusters) = start(&fit, &check, k)?;
    let (planes, _) = fit_ls(&fit, &clusters);
    Ok(Pieces {
        w: prune(&planes, &fit),
        offset,
    })
}
