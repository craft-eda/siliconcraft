//! Macro legalisation (mLG) by simulated annealing, ePlaceMS15 (Lu et al., IEEE TCAD 2015)
//! section VII and Fig. 7 (p. 10).
//!
//! The standard cells stay where mGP left them; only the movable macros (objects taller than a
//! row) move. The cost of a layout `v` is
//!
//! `f(v) = HPWL(v) + mu_D D(v) + mu_O O_m(v)` (Eq. 30)
//!
//! with `D` the standard-cell area that the macros cover and `O_m` the macro overlap. `mu_D =
//! HPWL / D` is set once at the start; `mu_O = (HPWL + mu_D D) / O_m` at the start and is
//! multiplied by `beta` (1.5) at each mLG iteration `j`. In each mLG iteration the annealer
//! makes `k_max` moves: it picks a macro at random (see below) and a move within the radius
//! `r_j = R / sqrt(m) radius beta^j` per axis (`R` the width or height of the core, `m` the
//! number of macros, `radius` 0.05), and accepts a cost change `Delta f` when a uniform `tau`
//! in `[0, 1)` is below `exp(-Delta f / t_j,k)`. The temperature is
//! `t_j,k = Delta f_max(j, k) f / ln 2`, with `Delta f_max` a share of the cost that falls
//! linearly from `dfmax_start beta^j` (0.03) at the first move to `dfmax_end beta^j` (0.0001)
//! at move `k_max`, so a cost increase of that share is accepted with probability 1/2. mLG
//! ends as soon as `O_m = 0` (the overlap check of Fig. 7 after every move).
//!
//! # Our choices
//!
//! - `O_m` is the overlap area of every pair of macros plus the area of each macro outside the
//!   row segments (a fixed object, a hard blockage, a gap between rows or the outside of the
//!   core): ePlaceMS15 names only the macro overlap, but a macro on a fixed object is not
//!   legal either. It is exact (integer arithmetic), so `O_m = 0` means that the macros are
//!   legal for the checker.
//! - Every macro sits on a row and a site at all times: its lower edge on the lower edge of a
//!   row of its orientation (the first row at that `y`) with the macro below the top of the
//!   core, its left edge on a site of the row at that `y` that holds the target point (or the
//!   nearest row), inside the core. A move snaps its target there (nearest row, nearest site,
//!   half away from zero). The start is the snapped mGP position.
//! - A move picks a macro at random among those whose share of `O_m` (its overlap with the
//!   others plus its area outside the segments) is above 0, not among all macros. With all
//!   2485 macros of ISPD 2005 bigblue3 the temperature accepts almost every move, so picking
//!   from all of them is a random walk: measured on an unconverged mGP result of bigblue3, 1697
//!   macros still overlapped after 10 mLG iterations. Picking from the overlapping ones
//!   reaches `O_m = 0` in 4 iterations with the HPWL up 0.53 percent (design page
//!   `global-placement`). A legal macro moves only once a move of another one overlaps it.
//! - `k_max` is `sa_iters m` (ePlaceMS15 prints no value); the radius stays `r_j` for every
//!   move of iteration `j` (the paper gives `r_j,0` only).
//! - `D` is the sum over the macros of the cell area under each, so a cell under two
//!   overlapping macros counts twice (the same once `O_m = 0`). The cell area is spread
//!   evenly over each bin of the density grid (the caller passes its size) and integrated
//!   bilinearly, so `D` of a rectangle is exact where its edges fall on bin edges.
//! - When `D = 0` at the start, `mu_D` is `HPWL` over the total macro area; when
//!   `HPWL + mu_D D = 0`, `mu_O` is 1.
//! - The HPWL is unweighted, with pins in the snapshot orientations, in `f64` per net.
//!
//! # Determinism
//!
//! The annealer is serial: iteration `j` draws from `Env::rng(TaskKey(16 + j))`, in this order
//! per move: the macro (`below` the count of overlapping macros, an index into a list kept by
//! swap-remove), the `x` and `y` offsets (`next_f64` each), and `tau` only when the cost
//! rises. The cost is recomputed in a fixed order at the start of every mLG iteration, so the
//! result does not depend on the thread count.
//!
//! No code of another placer was read for this module.

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::many_single_char_names,
    reason = "coordinates in f64 far below 2^52; snapped positions come from finite clamped f64; \
              coordinates and the letters of Eq. 30"
)]

use std::f64::consts::LN_2;
use std::ops::Range;

use sc_api::diag::Diagnostic;
use sc_core::geom::{Orient, Rect};
use sc_kernel::{Env, TaskKey};

use crate::check::NAMES_KEPT;
use crate::codes::{MACRO_OFF_ROWS, MACROS_OVERLAP};
use crate::knobs::MlgKnobs;
use crate::model::PlaceModel;

/// The annealing moves per charge of the job: the job is charged this many units before every
/// batch of this many moves. It sets the charge granularity only.
pub const MLG_CHARGE_BATCH: u64 = 1024;

/// What macro legalisation did.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MlgStats {
    /// The number of movable macros.
    pub macros: usize,
    /// The mLG iterations run.
    pub iters: usize,
    /// The annealing moves tried.
    pub moves: u64,
    /// The moves accepted.
    pub accepted: u64,
    /// The macro overlap `O_m` of the snapped start, in square DBU.
    pub overlap_start: f64,
    /// The HPWL of the snapped start and of the result, in DBU.
    pub hpwl_start: f64,
    pub hpwl_end: f64,
    /// The cell area `D` under the macros at the snapped start and at the end, square DBU.
    pub covered_start: f64,
    pub covered_end: f64,
}

/// The result of macro legalisation.
#[derive(Clone, Debug, PartialEq)]
pub struct MlgResult {
    /// Lower-left `x` of every object of the model.
    pub x: Vec<f64>,
    /// Lower-left `y` of every object of the model.
    pub y: Vec<f64>,
    /// What it did.
    pub stats: MlgStats,
}

/// `beta^j`.
fn beta_pow(beta: f64, j: usize) -> f64 {
    libm::pow(beta, f64::from(u32::try_from(j).unwrap_or(u32::MAX)))
}

/// The temperature of move `k` of `k_max` in mLG iteration `j` at the cost `cost`:
/// `Delta f_max f / ln 2` with `Delta f_max = (dfmax_start + (dfmax_end - dfmax_start) k /
/// k_max) beta^j` (ePlaceMS15 section VII, p. 10).
#[must_use]
pub fn temperature(j: usize, k: u64, k_max: u64, cost: f64, knobs: &MlgKnobs) -> f64 {
    let frac = if k_max == 0 {
        0.0
    } else {
        k as f64 / k_max as f64
    };
    let share = (knobs.dfmax_start + (knobs.dfmax_end - knobs.dfmax_start) * frac)
        * beta_pow(knobs.beta, j);
    share * cost / LN_2
}

/// The move radius in `x` and `y` of mLG iteration `j` for `macros` macros in `region`:
/// `R / sqrt(m) radius beta^j` per axis (ePlaceMS15 section VII, p. 10).
#[must_use]
pub fn radius(j: usize, macros: usize, region: &Rect, knobs: &MlgKnobs) -> (f64, f64) {
    let root = libm::sqrt(macros.max(1) as f64);
    let b = beta_pow(knobs.beta, j);
    (
        region.width() as f64 / root * knobs.radius * b,
        region.height() as f64 / root * knobs.radius * b,
    )
}

/// The movable macros of `m`, ascending.
fn macro_list(m: &PlaceModel) -> Vec<usize> {
    (0..m.objs.len())
        .filter(|&i| m.objs.movable[i] && m.objs.multi_row[i])
        .collect()
}

/// The rows by `y`, with merged segment intervals for constructive macro legalisation.
struct Rows {
    row_h: i64,
    /// The distinct row `y`, ascending.
    ys: Vec<i64>,
    /// Per `y`, the range of `PlaceModel::rows.rows` and of `PlaceModel::rows.segments`.
    row_runs: Vec<Range<usize>>,
    seg_runs: Vec<Range<usize>>,
    /// Merged contiguous free `[x_lo, x_hi)` intervals per row `y` (range per `ys` entry).
    merged: Vec<(i64, i64)>,
    merged_runs: Vec<Range<usize>>,
    /// Per orientation that a first row at some `y` has, those `y`, ascending.
    by_orient: Vec<(Orient, Vec<i64>)>,
}

/// The ranges of `items` (in `y` order) per distinct `y` of `ys`.
fn ranges(ys: &[i64], items: impl Iterator<Item = i64>) -> Vec<Range<usize>> {
    let mut out = vec![0..0; ys.len()];
    for (k, y) in items.enumerate() {
        if let Ok(at) = ys.binary_search(&y) {
            let r = &mut out[at];
            if r.start == r.end {
                *r = k..k + 1;
            } else {
                r.end = k + 1;
            }
        }
    }
    out
}

impl Rows {
    fn new(m: &PlaceModel) -> Self {
        let mut ys: Vec<i64> = m.rows.rows.iter().map(|r| i64::from(r.y)).collect();
        ys.dedup();
        let rows = ranges(&ys, m.rows.rows.iter().map(|r| i64::from(r.y)));
        let segs = ranges(&ys, m.rows.segments.iter().map(|s| i64::from(s.y)));
        let mut by_orient: Vec<(Orient, Vec<i64>)> = Vec::new();
        for (k, &y) in ys.iter().enumerate() {
            let o = m.rows.rows[rows[k].start].orient;
            match by_orient.iter_mut().find(|e| e.0 == o) {
                Some(e) => e.1.push(y),
                None => by_orient.push((o, vec![y])),
            }
        }
        let mut merged: Vec<(i64, i64)> = Vec::with_capacity(m.rows.segments.len());
        let mut merged_runs = Vec::with_capacity(ys.len());
        for seg_run in &segs {
            let start = merged.len();
            for s in &m.rows.segments[seg_run.clone()] {
                let (lo, hi) = (i64::from(s.x_lo), i64::from(s.x_hi));
                if let Some(last) = merged[start..].last_mut()
                    && lo <= last.1
                {
                    last.1 = last.1.max(hi);
                } else if lo < hi {
                    merged.push((lo, hi));
                }
            }
            merged_runs.push(start..merged.len());
        }
        Self {
            row_h: i64::from(m.rows.height),
            ys,
            row_runs: rows,
            seg_runs: segs,
            merged,
            merged_runs,
            by_orient,
        }
    }

    /// Free `[x_lo, x_hi)` intervals of width at least `w` across all rows covered by
    /// `[y, y + ceil_div(h, row_h) * row_h)`.
    fn free_spans(
        &self,
        y: i64,
        (w, h): (i64, i64),
        out: &mut Vec<(i64, i64)>,
        tmp: &mut Vec<(i64, i64)>,
    ) {
        out.clear();
        let rows = ceil_div(h, self.row_h);
        let Ok(first) = self.ys.binary_search(&y) else {
            return;
        };
        for &(lo, hi) in &self.merged[self.merged_runs[first].clone()] {
            if hi - lo >= w {
                out.push((lo, hi));
            }
        }
        if out.is_empty() {
            return;
        }
        for r in 1..rows {
            let ry = y + r * self.row_h;
            let cand_idx = usize::try_from(r).ok().and_then(|ru| first.checked_add(ru));
            let at = if cand_idx.is_some_and(|i| self.ys.get(i).copied() == Some(ry)) {
                cand_idx.unwrap_or(0)
            } else if let Ok(found) = self.ys.binary_search(&ry) {
                found
            } else {
                out.clear();
                return;
            };
            let b_slice = &self.merged[self.merged_runs[at].clone()];
            tmp.clear();
            let (mut i, mut j) = (0, 0);
            while i < out.len() && j < b_slice.len() {
                let (a0, a1) = out[i];
                let (b0, b1) = b_slice[j];
                let lo = a0.max(b0);
                let hi = a1.min(b1);
                if hi - lo >= w {
                    tmp.push((lo, hi));
                }
                if a1 < b1 {
                    i += 1;
                } else {
                    j += 1;
                }
            }
            std::mem::swap(out, tmp);
            if out.is_empty() {
                return;
            }
        }
    }

    /// The length of `[x0, x1)` that the segments at `y` cover.
    fn covered(&self, m: &PlaceModel, y: i64, x0: i64, x1: i64) -> i64 {
        let Ok(k) = self.ys.binary_search(&y) else {
            return 0;
        };
        let segs = &m.rows.segments[self.seg_runs[k].clone()];
        let first = segs.partition_point(|s| i64::from(s.x_hi) <= x0);
        let mut len = 0;
        for s in &segs[first..] {
            let (lo, hi) = (i64::from(s.x_lo), i64::from(s.x_hi));
            if lo >= x1 {
                break;
            }
            len += hi.min(x1) - lo.max(x0);
        }
        len
    }

    /// The area of the box `(x, y, w, h)` outside the row segments; `y` is on a row edge. A box
    /// that ends inside a row takes that row.
    fn blocked(&self, m: &PlaceModel, b: Box2) -> i128 {
        let rows = ceil_div(b.h, self.row_h);
        (0..rows)
            .map(|r| {
                let free = b.w - self.covered(m, b.y + r * self.row_h, b.x, b.x + b.w);
                i128::from(free) * i128::from(self.row_h)
            })
            .sum()
    }
}

/// `ceil(a / b)` for any signed integer `a` and `b > 0`.
fn ceil_div(a: i64, b: i64) -> i64 {
    -((-a).div_euclid(b))
}

/// A box with integer lower-left corner and size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Box2 {
    x: i64,
    y: i64,
    w: i64,
    h: i64,
}

impl Box2 {
    /// The area of the intersection with `o`.
    fn overlap(&self, o: &Self) -> i128 {
        let dx = (self.x + self.w).min(o.x + o.w) - self.x.max(o.x);
        let dy = (self.y + self.h).min(o.y + o.h) - self.y.max(o.y);
        if dx > 0 && dy > 0 {
            i128::from(dx) * i128::from(dy)
        } else {
            0
        }
    }
}

/// `PLC0503` for the first movable macro that cannot be legal anywhere: a box larger than the
/// core, or no row `y` of its orientation that keeps it below the top of the core. A height that
/// is not a whole number of rows is fine: a macro of a kit has the size of its LEF, and the row it
/// ends in is its own.
///
/// # Errors
///
/// `PLC0503`.
pub fn check_macros(m: &PlaceModel) -> Result<(), Diagnostic> {
    let rows = Rows::new(m);
    let top = i64::from(m.region.hi.y);
    for i in macro_list(m) {
        let o = m.objs.orient[i];
        let (w, h) = m.objs.size(i, o);
        let (w, h) = (i64::from(w), i64::from(h));
        let reason = if rows.row_h <= 0 {
            Some("the rows have no height")
        } else if w > m.region.width() || h > m.region.height() {
            Some("it is larger than the rows")
        } else if !rows
            .by_orient
            .iter()
            .any(|e| e.0 == o && e.1.first().is_some_and(|&y| y + h <= top))
        {
            Some("no row of its orientation has room above it")
        } else {
            None
        };
        if let Some(reason) = reason {
            return Err(Diagnostic::new(
                MACRO_OFF_ROWS,
                format!(
                    "movable macro {} ({w} by {h} DBU, {o:?}) cannot sit on the rows ({} DBU tall): {reason}",
                    m.objs.name[i], rows.row_h
                ),
            ));
        }
    }
    Ok(())
}

/// The standard-cell area of the bins of an `g` by `g` grid on the core, as prefix sums.
struct Raster {
    g: usize,
    x0: f64,
    y0: f64,
    bw: f64,
    bh: f64,
    /// `s[i (g + 1) + j]`: the area in the bins `< i` in `x` and `< j` in `y`.
    s: Vec<f64>,
}

impl Raster {
    /// The raster of the movable standard cells at `x`, `y`, added serially in object order.
    fn new(m: &PlaceModel, x: &[f64], y: &[f64], g: usize) -> Self {
        let g = g.max(1);
        let x0 = f64::from(m.region.lo.x);
        let y0 = f64::from(m.region.lo.y);
        let bw = m.region.width() as f64 / g as f64;
        let bh = m.region.height() as f64 / g as f64;
        let mut a = vec![0.0; g * g];
        let span = |lo: f64, hi: f64, o: f64, b: f64| -> Option<(usize, usize)> {
            let (p, q) = ((lo - o) / b, (hi - o) / b);
            if !(q > 0.0 && p < g as f64 && q > p) {
                return None;
            }
            let first = (p.floor().max(0.0) as usize).min(g - 1);
            let last = ((q.ceil() - 1.0).max(0.0) as usize).min(g - 1);
            Some((first, last))
        };
        for i in 0..m.objs.len() {
            if !m.objs.movable[i] || m.objs.multi_row[i] {
                continue;
            }
            let (w, h) = m.objs.size(i, m.objs.orient[i]);
            let (lx, hx) = (x[i], x[i] + f64::from(w));
            let (ly, hy) = (y[i], y[i] + f64::from(h));
            let (Some((i0, i1)), Some((j0, j1))) = (span(lx, hx, x0, bw), span(ly, hy, y0, bh))
            else {
                continue;
            };
            for ix in i0..=i1 {
                let ox = hx.min(x0 + (ix + 1) as f64 * bw) - lx.max(x0 + ix as f64 * bw);
                if ox <= 0.0 {
                    continue;
                }
                for iy in j0..=j1 {
                    let oy = hy.min(y0 + (iy + 1) as f64 * bh) - ly.max(y0 + iy as f64 * bh);
                    if oy > 0.0 {
                        a[ix * g + iy] += ox * oy;
                    }
                }
            }
        }
        let n = g + 1;
        let mut s = vec![0.0; n * n];
        for ix in 0..g {
            let mut col = 0.0;
            for iy in 0..g {
                col += a[ix * g + iy];
                s[(ix + 1) * n + iy + 1] = s[ix * n + iy + 1] + col;
            }
        }
        Self {
            g,
            x0,
            y0,
            bw,
            bh,
            s,
        }
    }

    /// The area from the core's lower-left corner to `(x, y)`, bilinear in a bin.
    fn cumulative(&self, x: f64, y: f64) -> f64 {
        let g = self.g;
        let n = g + 1;
        let fx = ((x - self.x0) / self.bw).clamp(0.0, g as f64);
        let fy = ((y - self.y0) / self.bh).clamp(0.0, g as f64);
        let i = (fx.floor() as usize).min(g - 1);
        let j = (fy.floor() as usize).min(g - 1);
        let (tx, ty) = (fx - i as f64, fy - j as f64);
        let s = |a: usize, b: usize| self.s[a * n + b];
        let (s00, s10, s01, s11) = (s(i, j), s(i + 1, j), s(i, j + 1), s(i + 1, j + 1));
        s00 + tx * (s10 - s00) + ty * (s01 - s00) + tx * ty * (s11 - s10 - s01 + s00)
    }

    /// The cell area in the box `b`.
    fn area(&self, b: Box2) -> f64 {
        let (x0, y0) = (b.x as f64, b.y as f64);
        let (x1, y1) = ((b.x + b.w) as f64, (b.y + b.h) as f64);
        let v = self.cumulative(x1, y1) - self.cumulative(x0, y1) - self.cumulative(x1, y0)
            + self.cumulative(x0, y0);
        v.max(0.0)
    }
}

/// The HPWL of net `n` with the positions `x`, `y` (pins in the snapshot orientations).
fn net_len(m: &PlaceModel, n: usize, x: &[f64], y: &[f64]) -> f64 {
    let pins = m.nets.row(n);
    if pins.len() < 2 {
        return 0.0;
    }
    let (mut x0, mut x1) = (f64::INFINITY, f64::NEG_INFINITY);
    let (mut y0, mut y1) = (f64::INFINITY, f64::NEG_INFINITY);
    for p in pins {
        let (obj, slot) = (p.obj as usize, p.slot as usize);
        let off = m.pin_off2(obj, slot, m.objs.orient[obj]);
        let (px, py) = (x[obj] + off[0] as f64 / 2.0, y[obj] + off[1] as f64 / 2.0);
        x0 = x0.min(px);
        x1 = x1.max(px);
        y0 = y0.min(py);
        y1 = y1.max(py);
    }
    (x1 - x0) + (y1 - y0)
}

/// A pin of a movable macro on a macro net, with precomputed north/snapshot offset `/ 2.0`.
#[derive(Clone, Copy)]
struct MacroPin {
    obj: u32,
    ox: f64,
    oy: f64,
}

/// Static bounding box (over non-macro pins) and slice of movable-macro pins of one macro net.
struct MacroNet {
    sx0: f64,
    sx1: f64,
    sy0: f64,
    sy1: f64,
    pins: Range<usize>,
}

/// Scratch vectors reused during constructive macro legalisation.
#[derive(Default)]
struct ConstructiveScratch {
    spans: Vec<(i64, i64)>,
    tmp: Vec<(i64, i64)>,
    forb: Vec<(i64, i64)>,
    ranges: Vec<(i64, i64, i64, i64)>,
}

/// The annealer state.
struct Anneal<'a> {
    m: &'a PlaceModel,
    rows: Rows,
    raster: Raster,
    /// The macros (object indices), their boxes, their row lists and the count of usable `y`.
    macros: Vec<usize>,
    boxes: Vec<Box2>,
    ylist: Vec<usize>,
    ycount: Vec<usize>,
    /// The nets of each macro, ascending, once each.
    nets: Vec<Vec<u32>>,
    /// Index of each net in `macro_nets`, or `u32::MAX` for non-macro nets.
    net_dense: Vec<u32>,
    macro_nets: Vec<MacroNet>,
    macro_pins: Vec<MacroPin>,
    /// Positions of every object.
    x: Vec<f64>,
    y: Vec<f64>,
    /// The HPWL of every net, the cell area under and the blocked area of every macro.
    len: Vec<f64>,
    cover: Vec<f64>,
    blk: Vec<i128>,
    /// `O_m`, and each macro's share: its overlap with the others plus its blocked area.
    om: i128,
    own: Vec<i128>,
    /// The macros (indices into `macros`) whose share is above 0, and where each one is in that
    /// list (`usize::MAX` when not).
    active: Vec<usize>,
    at: Vec<usize>,
}

impl<'a> Anneal<'a> {
    fn build_macro_net_cache(
        m: &PlaceModel,
        macros: &[usize],
        x: &[f64],
        y: &[f64],
    ) -> (Vec<Vec<u32>>, Vec<u32>, Vec<MacroNet>, Vec<MacroPin>) {
        let mut slot = vec![usize::MAX; m.objs.len()];
        for (k, &i) in macros.iter().enumerate() {
            slot[i] = k;
        }
        let mut nets: Vec<Vec<u32>> = vec![Vec::new(); macros.len()];
        let mut net_dense = vec![u32::MAX; m.net_count()];
        let mut macro_nets = Vec::new();
        let mut macro_pins = Vec::new();
        for (net, dense_slot) in net_dense.iter_mut().enumerate() {
            let pins = m.nets.row(net);
            if pins.len() < 2 {
                continue;
            }
            let id = u32::try_from(net).unwrap_or(u32::MAX);
            let mut sx0 = f64::INFINITY;
            let mut sx1 = f64::NEG_INFINITY;
            let mut sy0 = f64::INFINITY;
            let mut sy1 = f64::NEG_INFINITY;
            let start = macro_pins.len();
            for p in pins {
                let obj = p.obj as usize;
                let off = m.pin_off2(obj, p.slot as usize, m.objs.orient[obj]);
                let (ox, oy) = (off[0] as f64 / 2.0, off[1] as f64 / 2.0);
                let k = slot[obj];
                if k == usize::MAX {
                    let (px, py) = (x[obj] + ox, y[obj] + oy);
                    sx0 = sx0.min(px);
                    sx1 = sx1.max(px);
                    sy0 = sy0.min(py);
                    sy1 = sy1.max(py);
                } else {
                    if nets[k].last() != Some(&id) {
                        nets[k].push(id);
                    }
                    macro_pins.push(MacroPin { obj: p.obj, ox, oy });
                }
            }
            if macro_pins.len() > start {
                *dense_slot = u32::try_from(macro_nets.len()).unwrap_or(u32::MAX);
                macro_nets.push(MacroNet {
                    sx0,
                    sx1,
                    sy0,
                    sy1,
                    pins: start..macro_pins.len(),
                });
            }
        }
        (nets, net_dense, macro_nets, macro_pins)
    }

    fn new(m: &'a PlaceModel, x: &[f64], y: &[f64], grid: usize) -> Self {
        let n = m.objs.len();
        let macros = macro_list(m);
        let rows = Rows::new(m);
        let raster = Raster::new(m, x, y, grid);
        let top = i64::from(m.region.hi.y);
        let mut ylist = Vec::with_capacity(macros.len());
        let mut ycount = Vec::with_capacity(macros.len());
        for &i in &macros {
            let o = m.objs.orient[i];
            let h = i64::from(m.objs.size(i, o).1);
            let k = rows.by_orient.iter().position(|e| e.0 == o).unwrap_or(0);
            ylist.push(k);
            ycount.push(
                rows.by_orient
                    .get(k)
                    .map_or(0, |e| e.1.partition_point(|&yy| yy + h <= top)),
            );
        }
        let (nets, net_dense, macro_nets, macro_pins) =
            Self::build_macro_net_cache(m, &macros, x, y);
        let mut a = Self {
            m,
            rows,
            raster,
            boxes: Vec::with_capacity(macros.len()),
            macros,
            ylist,
            ycount,
            nets,
            net_dense,
            macro_nets,
            macro_pins,
            x: x[..n].to_vec(),
            y: y[..n].to_vec(),
            len: Vec::new(),
            cover: Vec::new(),
            blk: Vec::new(),
            om: 0,
            own: Vec::new(),
            active: Vec::new(),
            at: Vec::new(),
        };
        for k in 0..a.macros.len() {
            let i = a.macros[k];
            let (w, h) = m.objs.size(i, m.objs.orient[i]);
            let (sx, sy) = a.snap(k, a.x[i], a.y[i], i64::from(w));
            a.boxes.push(Box2 {
                x: sx,
                y: sy,
                w: i64::from(w),
                h: i64::from(h),
            });
            a.x[i] = sx as f64;
            a.y[i] = sy as f64;
        }
        a.len = (0..m.net_count()).map(|net| a.fast_net_len(net)).collect();
        a.cover = a.boxes.iter().map(|&b| a.raster.area(b)).collect();
        a.blk = a.boxes.iter().map(|&b| a.rows.blocked(m, b)).collect();
        let mut own = a.blk.clone();
        for p in 0..a.boxes.len() {
            for q in p + 1..a.boxes.len() {
                let o = a.boxes[p].overlap(&a.boxes[q]);
                own[p] += o;
                own[q] += o;
            }
        }
        // Each pair counts once in O_m and in the shares of both.
        a.om = a.blk.iter().sum::<i128>()
            + (own.iter().sum::<i128>() - a.blk.iter().sum::<i128>()) / 2;
        a.at = vec![usize::MAX; own.len()];
        a.own = own;
        for k in 0..a.own.len() {
            a.track(k);
        }
        a
    }

    /// The HPWL of net `net` using cached static pin bounds for macro nets.
    fn fast_net_len(&self, net: usize) -> f64 {
        let dense = self.net_dense[net];
        if dense == u32::MAX {
            return net_len(self.m, net, &self.x, &self.y);
        }
        let mn = &self.macro_nets[dense as usize];
        let (mut x0, mut x1) = (mn.sx0, mn.sx1);
        let (mut y0, mut y1) = (mn.sy0, mn.sy1);
        for p in &self.macro_pins[mn.pins.clone()] {
            let obj = p.obj as usize;
            let (px, py) = (self.x[obj] + p.ox, self.y[obj] + p.oy);
            x0 = x0.min(px);
            x1 = x1.max(px);
            y0 = y0.min(py);
            y1 = y1.max(py);
        }
        (x1 - x0) + (y1 - y0)
    }

    /// Puts macro `k` into the active list or takes it out, by its share.
    fn track(&mut self, k: usize) {
        let inside = self.at[k] != usize::MAX;
        if self.own[k] > 0 && !inside {
            self.at[k] = self.active.len();
            self.active.push(k);
        } else if self.own[k] == 0 && inside {
            let slot = self.at[k];
            self.active.swap_remove(slot);
            if let Some(&moved) = self.active.get(slot) {
                self.at[moved] = slot;
            }
            self.at[k] = usize::MAX;
        }
    }

    /// The corner on a row and a site nearest to `(tx, ty)` for macro `k` of width `w`: see the
    /// module docs.
    fn snap(&self, k: usize, tx: f64, ty: f64, w: i64) -> (i64, i64) {
        let r = &self.m.region;
        let ys = &self.rows.by_orient[self.ylist[k]].1[..self.ycount[k]];
        let at = ys.partition_point(|&yy| (yy as f64) < ty);
        let y = match (at.checked_sub(1).map(|a| ys[a]), ys.get(at)) {
            (Some(lo), Some(&hi)) => {
                if ty - lo as f64 <= hi as f64 - ty {
                    lo
                } else {
                    hi
                }
            }
            (Some(lo), None) => lo,
            (None, Some(&hi)) => hi,
            (None, None) => i64::from(r.lo.y),
        };
        let rows = self.rows.ys.binary_search(&y).map_or(&[][..], |k| {
            &self.m.rows.rows[self.rows.row_runs[k].clone()]
        });
        let pick = rows
            .partition_point(|row| f64::from(row.x_lo) <= tx)
            .saturating_sub(1);
        let (origin, pitch) = rows.get(pick).map_or((i64::from(r.lo.x), 1), |row| {
            (i64::from(row.x_lo), i64::from(row.site_w).max(1))
        });
        let steps = libm::round((tx - origin as f64) / pitch as f64);
        let mut x = origin + steps as i64 * pitch;
        let (lo, hi) = (i64::from(r.lo.x), i64::from(r.hi.x) - w);
        // Whole sites back inside the core; a macro wider than the core is refused before.
        if x > hi {
            x -= ceil_div(x - hi, pitch) * pitch;
        }
        if x < lo {
            x += ceil_div(lo - x, pitch) * pitch;
        }
        (x, y)
    }

    fn hpwl(&self) -> f64 {
        self.len.iter().sum()
    }

    fn covered(&self) -> f64 {
        self.cover.iter().sum()
    }

    /// The macros that overlap another one or the space outside the segments, ascending.
    fn overlapping(&self) -> Vec<usize> {
        let n = self.boxes.len();
        let mut bad: Vec<bool> = self.blk.iter().map(|&b| b > 0).collect();
        for p in 0..n {
            for q in p + 1..n {
                if self.boxes[p].overlap(&self.boxes[q]) > 0 {
                    bad[p] = true;
                    bad[q] = true;
                }
            }
        }
        (0..n).filter(|&k| bad[k]).map(|k| self.macros[k]).collect()
    }

    /// Legal site-aligned `x` intervals `[s_lo, s_hi]` on row `y` with `(origin, pitch)` where a
    /// box of size `(w, h)` clears all row segments and `placed` macros.
    fn legal_x_ranges(
        &self,
        y: i64,
        (w, h): (i64, i64),
        placed: &[Box2],
        sc: &mut ConstructiveScratch,
    ) {
        sc.ranges.clear();
        self.rows.free_spans(y, (w, h), &mut sc.spans, &mut sc.tmp);
        if sc.spans.is_empty() {
            return;
        }
        let Ok(y_idx) = self.rows.ys.binary_search(&y) else {
            return;
        };
        sc.forb.clear();
        for q in placed {
            if q.y < y + h && y < q.y + q.h {
                sc.forb.push((q.x - w, q.x + q.w));
            }
        }
        sc.forb.sort_unstable();
        let row_slice = &self.m.rows.rows[self.rows.row_runs[y_idx].clone()];
        for &(s_lo, s_hi) in &sc.spans {
            for r in row_slice {
                let lo = s_lo.max(i64::from(r.x_lo));
                let hi = s_hi.min(i64::from(r.x_hi));
                let hi_x = hi - w;
                if lo > hi_x {
                    continue;
                }
                let origin = i64::from(r.x_lo);
                let pitch = i64::from(r.site_w).max(1);
                let mut cur = lo;
                for &(fb_lo, fb_hi) in &sc.forb {
                    if fb_hi <= cur {
                        continue;
                    }
                    if cur <= fb_lo {
                        let gap_hi = fb_lo.min(hi_x);
                        let s0 = origin + ceil_div(cur - origin, pitch) * pitch;
                        let s1 = origin + (gap_hi - origin).div_euclid(pitch) * pitch;
                        if s0 <= s1 {
                            sc.ranges.push((s0, s1, origin, pitch));
                        }
                    }
                    cur = cur.max(fb_hi);
                    if cur > hi_x {
                        break;
                    }
                }
                if cur <= hi_x {
                    let s0 = origin + ceil_div(cur - origin, pitch) * pitch;
                    let s1 = origin + (hi_x - origin).div_euclid(pitch) * pitch;
                    if s0 <= s1 {
                        sc.ranges.push((s0, s1, origin, pitch));
                    }
                }
            }
        }
    }

    /// Nearest conflict-free legal box for macro `k` targeting `(tx, ty)`.
    fn nearest_place(
        &self,
        k: usize,
        (tx, ty): (i64, i64),
        placed: &[Box2],
        sc: &mut ConstructiveScratch,
    ) -> Option<Box2> {
        let b = self.boxes[k];
        let (w, h) = (b.w, b.h);
        let ys = &self.rows.by_orient[self.ylist[k]].1[..self.ycount[k]];
        let mid = ys.partition_point(|&yy| yy <= ty);
        let mut left = mid.checked_sub(1);
        let mut right = (mid < ys.len()).then_some(mid);
        let mut best: Option<(i128, i64, i64)> = None;
        while left.is_some() || right.is_some() {
            let take_left = match (left, right) {
                (Some(l), Some(r)) => (ty - ys[l]).abs() <= (ys[r] - ty).abs(),
                (Some(_), None) => true,
                (None, Some(_)) => false,
                (None, None) => unreachable!(),
            };
            let y = if take_left {
                let l = left.unwrap_or(0);
                left = l.checked_sub(1);
                ys[l]
            } else {
                let r = right.unwrap_or(0);
                right = (r + 1 < ys.len()).then_some(r + 1);
                ys[r]
            };
            let dy = i128::from(y - ty);
            let dy2 = dy * dy;
            if best.is_some_and(|(bd, _, _)| dy2 > bd) {
                break;
            }
            self.legal_x_ranges(y, (w, h), placed, sc);
            for &(s0, s1, origin, pitch) in &sc.ranges {
                let kf = (tx - origin).div_euclid(pitch);
                for cand in [
                    (origin + kf * pitch).clamp(s0, s1),
                    (origin + (kf + 1) * pitch).clamp(s0, s1),
                ] {
                    let dx = i128::from(cand - tx);
                    let d2 = dx * dx + dy2;
                    if best.is_none_or(|cur| (d2, y, cand) < cur) {
                        best = Some((d2, y, cand));
                    }
                }
            }
        }
        best.map(|(_, y, x)| Box2 { x, y, w, h })
    }

    /// Places `order` in sequence at each macro's nearest conflict-free legal slot (`NTUplace3`).
    fn place_nearest_subset(
        &self,
        order: &[usize],
        placed: &mut Vec<Box2>,
        sc: &mut ConstructiveScratch,
    ) -> Option<Vec<(usize, Box2)>> {
        let mut out = Vec::with_capacity(order.len());
        for &k in order {
            let target = (self.boxes[k].x, self.boxes[k].y);
            let chosen = self.nearest_place(k, target, placed, sc)?;
            placed.push(chosen);
            out.push((k, chosen));
        }
        Some(out)
    }

    /// Packs all macros bottom-left along legal rows in `order` (Baker, Coffman and Rivest 1980).
    fn place_bottom_left(
        &self,
        order: &[usize],
        sc: &mut ConstructiveScratch,
    ) -> Option<Vec<Box2>> {
        let mut placed = Vec::with_capacity(order.len());
        let mut by_idx = vec![
            Box2 {
                x: 0,
                y: 0,
                w: 0,
                h: 0
            };
            self.boxes.len()
        ];
        for &k in order {
            let b = self.boxes[k];
            let ys = &self.rows.by_orient[self.ylist[k]].1[..self.ycount[k]];
            let mut chosen: Option<Box2> = None;
            for &y in ys {
                self.legal_x_ranges(y, (b.w, b.h), &placed, sc);
                if let Some(&(s0, _, _, _)) = sc.ranges.first() {
                    chosen = Some(Box2 {
                        x: s0,
                        y,
                        w: b.w,
                        h: b.h,
                    });
                    break;
                }
            }
            let box2 = chosen?;
            placed.push(box2);
            by_idx[k] = box2;
        }
        Some(by_idx)
    }

    /// Applies settled constructive positions only if all overlap and blocked area are zero,
    /// refreshing `x`, `y`, `len`, `cover`, `blk`, `own`, `om` and leaving SA state intact otherwise.
    fn commit_constructive(&mut self, next_boxes: Vec<Box2>) -> bool {
        let blk: Vec<i128> = next_boxes
            .iter()
            .map(|&b| self.rows.blocked(self.m, b))
            .collect();
        if blk.iter().any(|&b| b > 0) {
            return false;
        }
        for p in 0..next_boxes.len() {
            for q in p + 1..next_boxes.len() {
                if next_boxes[p].overlap(&next_boxes[q]) > 0 {
                    return false;
                }
            }
        }
        self.boxes = next_boxes;
        for (k, &b) in self.boxes.iter().enumerate() {
            let i = self.macros[k];
            self.x[i] = b.x as f64;
            self.y[i] = b.y as f64;
        }
        for net in 0..self.m.net_count() {
            if self.net_dense[net] != u32::MAX {
                self.len[net] = self.fast_net_len(net);
            }
        }
        self.cover = self.boxes.iter().map(|&b| self.raster.area(b)).collect();
        self.blk = blk;
        self.own.fill(0);
        self.om = 0;
        self.active.clear();
        self.at.fill(usize::MAX);
        true
    }

    /// Deterministic constructive macro legaliser:
    /// 1) Keep currently non-overlapping SA macros fixed and place overlapping ones area-descending
    ///    at nearest legal positions;
    /// 2) Place all macros area-descending at nearest legal positions (`NTUplace3`);
    /// 3) Pack all macros bottom-left in size-descending orders (Baker, Coffman and Rivest 1980).
    fn constructive_legalize(&mut self) -> bool {
        let nm = self.boxes.len();
        let mut sc = ConstructiveScratch::default();

        // Pass A: keep already-legal macros fixed and resolve the rest around them.
        let mut overlapping: Vec<usize> = (0..nm).filter(|&k| self.own[k] > 0).collect();
        if !overlapping.is_empty() && overlapping.len() < nm {
            overlapping.sort_unstable_by_key(|&k| {
                let b = self.boxes[k];
                (
                    std::cmp::Reverse(i128::from(b.w) * i128::from(b.h)),
                    std::cmp::Reverse(b.w.max(b.h)),
                    k,
                )
            });
            let mut placed: Vec<Box2> = (0..nm)
                .filter(|&k| self.own[k] == 0)
                .map(|k| self.boxes[k])
                .collect();
            if let Some(moves) = self.place_nearest_subset(&overlapping, &mut placed, &mut sc) {
                let mut next = self.boxes.clone();
                for (k, b) in moves {
                    next[k] = b;
                }
                if self.commit_constructive(next) {
                    return true;
                }
            }
        }

        // Pass B: NTUplace3 area-descending minimum displacement over all macros.
        let mut by_area: Vec<usize> = (0..nm).collect();
        by_area.sort_unstable_by_key(|&k| {
            let b = self.boxes[k];
            (
                std::cmp::Reverse(i128::from(b.w) * i128::from(b.h)),
                std::cmp::Reverse(b.w.max(b.h)),
                k,
            )
        });
        let mut placed = Vec::with_capacity(nm);
        if let Some(moves) = self.place_nearest_subset(&by_area, &mut placed, &mut sc) {
            let mut next = self.boxes.clone();
            for (k, b) in moves {
                next[k] = b;
            }
            if self.commit_constructive(next) {
                return true;
            }
        }

        // Pass C: deterministic bottom-left packing for dense cores.
        let mut orders: [Vec<usize>; 3] = [(0..nm).collect(), (0..nm).collect(), (0..nm).collect()];
        orders[0].sort_unstable_by_key(|&k| {
            let b = self.boxes[k];
            (std::cmp::Reverse(b.h), std::cmp::Reverse(b.w), k)
        });
        orders[1].sort_unstable_by_key(|&k| {
            let b = self.boxes[k];
            (
                std::cmp::Reverse(b.h.max(b.w)),
                std::cmp::Reverse(i128::from(b.w) * i128::from(b.h)),
                k,
            )
        });
        orders[2].sort_unstable_by_key(|&k| {
            let b = self.boxes[k];
            (std::cmp::Reverse(b.w), std::cmp::Reverse(b.h), k)
        });
        for ord in &orders {
            if let Some(next) = self.place_bottom_left(ord, &mut sc)
                && self.commit_constructive(next)
            {
                return true;
            }
        }
        false
    }
}

/// Legalises the movable macros of `m` from the positions `x`, `y` (one per object; entries
/// after the objects, the fillers, are ignored) by simulated annealing; see the module docs.
/// `grid` is the side of the bin grid of the cell area. Returns the positions of every object:
/// the macros on rows and sites, every other object where it was.
///
/// Metrics per mLG iteration (from 1): `place.mlg.overlap` (`O_m`, square DBU),
/// `place.mlg.hpwl` (DBU), `place.mlg.covered` (`D`, square DBU) and `place.mlg.accepted`
/// (moves accepted in the iteration). Work: [`MLG_CHARGE_BATCH`] units before every batch of
/// that many moves.
///
/// # Errors
///
/// - `PLC0501` for a knob out of range, `PLC0503` for a macro that cannot sit on the rows.
/// - `PLC0502` when the macros still overlap after `outer_iters` iterations, with the overlap
///   area, the count and the first names.
/// - `KRN0002` and `KRN0003` from the job.
///
/// # Panics
///
/// When `x` or `y` has fewer entries than the model has objects.
pub fn legalize_macros(
    m: &PlaceModel,
    x: &[f64],
    y: &[f64],
    grid: usize,
    knobs: &MlgKnobs,
    env: &mut Env,
) -> Result<MlgResult, Diagnostic> {
    legalize_macros_with(m, x, y, grid, knobs, false, env)
}

/// [`legalize_macros`] with an optional constructive fallback when simulated annealing finishes
/// with remaining overlap (`O_m > 0`).
///
/// # Errors
/// Same as [`legalize_macros`].
#[allow(
    clippy::too_many_lines,
    reason = "one loop that follows Fig. 7 of ePlaceMS15 step by step"
)]
pub(crate) fn legalize_macros_with(
    m: &PlaceModel,
    x: &[f64],
    y: &[f64],
    grid: usize,
    knobs: &MlgKnobs,
    allow_constructive: bool,
    env: &mut Env,
) -> Result<MlgResult, Diagnostic> {
    let n = m.objs.len();
    assert!(x.len() >= n && y.len() >= n, "one position per object");
    knobs.check()?;
    check_macros(m)?;
    let job = env.job.clone();
    job.check()?;
    let mut a = Anneal::new(m, x, y, grid);
    let nm = a.macros.len();
    let mut stats = MlgStats {
        macros: nm,
        overlap_start: a.om as f64,
        hpwl_start: a.hpwl(),
        covered_start: a.covered(),
        ..MlgStats::default()
    };
    if nm == 0 || a.om == 0 {
        stats.hpwl_end = stats.hpwl_start;
        stats.covered_end = stats.covered_start;
        return Ok(MlgResult {
            x: a.x,
            y: a.y,
            stats,
        });
    }
    let (hpwl0, d0) = (stats.hpwl_start, stats.covered_start);
    let mu_d = if d0 > 0.0 {
        hpwl0 / d0
    } else {
        let area: f64 = a.boxes.iter().map(|b| (b.w * b.h) as f64).sum();
        hpwl0 / area
    };
    let base = hpwl0 + mu_d * d0;
    let mut mu_o = if base > 0.0 { base / a.om as f64 } else { 1.0 };
    let k_max = u64::try_from(knobs.sa_iters.saturating_mul(nm)).unwrap_or(u64::MAX);
    let mut moved: Vec<f64> = Vec::new();
    let mut changed: Vec<(usize, i128)> = Vec::new();
    let mut done = false;
    for j in 0..knobs.outer_iters {
        if j > 0 {
            mu_o *= knobs.beta;
        }
        let mut f = a.hpwl() + mu_d * a.covered() + mu_o * a.om as f64;
        let mut rng = env.rng(TaskKey(16 + u64::try_from(j).unwrap_or(u64::MAX)));
        let (rx, ry) = radius(j, nm, &m.region, knobs);
        let mut accepted = 0_u64;
        for k in 0..k_max {
            if stats.moves.is_multiple_of(MLG_CHARGE_BATCH) {
                job.charge(MLG_CHARGE_BATCH)?;
            }
            stats.moves += 1;
            let count = u64::try_from(a.active.len()).unwrap_or(u64::MAX);
            let p = a.active[usize::try_from(rng.below(count)).unwrap_or(0)];
            let i = a.macros[p];
            let old = a.boxes[p];
            let tx = old.x as f64 + (2.0 * rng.next_f64() - 1.0) * rx;
            let ty = old.y as f64 + (2.0 * rng.next_f64() - 1.0) * ry;
            let (nx, ny) = a.snap(p, tx, ty, old.w);
            if (nx, ny) == (old.x, old.y) {
                continue;
            }
            let new = Box2 {
                x: nx,
                y: ny,
                ..old
            };
            let mut dov: i128 = 0;
            changed.clear();
            for (q, b) in a.boxes.iter().enumerate() {
                if q != p {
                    let d = new.overlap(b) - old.overlap(b);
                    if d != 0 {
                        dov += d;
                        changed.push((q, d));
                    }
                }
            }
            let blk = a.rows.blocked(m, new);
            let dov = dov + blk - a.blk[p];
            let cover = a.raster.area(new);
            let dd = cover - a.cover[p];
            a.x[i] = nx as f64;
            a.y[i] = ny as f64;
            moved.clear();
            let mut dh = 0.0;
            for &net in &a.nets[p] {
                let l = a.fast_net_len(net as usize);
                dh += l - a.len[net as usize];
                moved.push(l);
            }
            let df = dh + mu_d * dd + mu_o * dov as f64;
            let take = df <= 0.0 || {
                let t = temperature(j, k, k_max, f, knobs);
                rng.next_f64() < libm::exp(-df / t)
            };
            if take {
                for (&net, &l) in a.nets[p].iter().zip(&moved) {
                    a.len[net as usize] = l;
                }
                a.boxes[p] = new;
                a.cover[p] = cover;
                a.own[p] += dov;
                a.track(p);
                for &(q, d) in &changed {
                    a.own[q] += d;
                    a.track(q);
                }
                a.blk[p] = blk;
                a.om += dov;
                f += df;
                accepted += 1;
                if a.om == 0 {
                    done = true;
                    break;
                }
            } else {
                a.x[i] = old.x as f64;
                a.y[i] = old.y as f64;
            }
        }
        stats.iters = j + 1;
        stats.accepted += accepted;
        let it = u32::try_from(j + 1).unwrap_or(u32::MAX);
        env.events
            .metric(Some(it), "place.mlg.overlap", a.om as f64);
        env.events.metric(Some(it), "place.mlg.hpwl", a.hpwl());
        env.events
            .metric(Some(it), "place.mlg.covered", a.covered());
        env.events
            .metric(Some(it), "place.mlg.accepted", accepted as f64);
        if done {
            break;
        }
    }
    if a.om > 0 && allow_constructive && a.constructive_legalize() {
        stats.iters += 1;
        let it = u32::try_from(stats.iters).unwrap_or(u32::MAX);
        env.events
            .metric(Some(it), "place.mlg.overlap", a.om as f64);
        env.events.metric(Some(it), "place.mlg.hpwl", a.hpwl());
        env.events
            .metric(Some(it), "place.mlg.covered", a.covered());
        env.events.metric(Some(it), "place.mlg.accepted", 0.0);
    }
    if a.om > 0 {
        let bad = a.overlapping();
        let names: Vec<&str> = bad
            .iter()
            .take(NAMES_KEPT)
            .map(|&i| &*m.objs.name[i])
            .collect();
        return Err(Diagnostic::new(
            MACROS_OVERLAP,
            format!(
                "after {} macro legalisation iterations {} macros still overlap each other or the space outside the row segments, {} square DBU in all: {}",
                stats.iters,
                bad.len(),
                a.om,
                names.join(", ")
            ),
        ));
    }
    stats.hpwl_end = a.hpwl();
    stats.covered_end = a.covered();
    Ok(MlgResult {
        x: a.x,
        y: a.y,
        stats,
    })
}
