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

/// The rows by `y`.
struct Rows {
    row_h: i64,
    /// The distinct row `y`, ascending.
    ys: Vec<i64>,
    /// Per `y`, the range of `PlaceModel::rows.rows` and of `PlaceModel::rows.segments`.
    row_runs: Vec<Range<usize>>,
    seg_runs: Vec<Range<usize>>,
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
        Self {
            row_h: i64::from(m.rows.height),
            ys,
            row_runs: rows,
            seg_runs: segs,
            by_orient,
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

/// `ceil(a / b)` for `a >= 0` and `b > 0`.
fn ceil_div(a: i64, b: i64) -> i64 {
    a / b + i64::from(a % b != 0)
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
        let mut slot = vec![usize::MAX; n];
        for (k, &i) in macros.iter().enumerate() {
            slot[i] = k;
        }
        let mut nets: Vec<Vec<u32>> = vec![Vec::new(); macros.len()];
        for net in 0..m.net_count() {
            let pins = m.nets.row(net);
            if pins.len() < 2 {
                continue;
            }
            let id = u32::try_from(net).unwrap_or(u32::MAX);
            for p in pins {
                let k = slot[p.obj as usize];
                if k != usize::MAX && nets[k].last() != Some(&id) {
                    nets[k].push(id);
                }
            }
        }
        let mut a = Self {
            m,
            rows,
            raster,
            boxes: Vec::with_capacity(macros.len()),
            macros,
            ylist,
            ycount,
            nets,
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
        a.len = (0..m.net_count())
            .map(|net| net_len(m, net, &a.x, &a.y))
            .collect();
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
#[allow(
    clippy::too_many_lines,
    reason = "one loop that follows Fig. 7 of ePlaceMS15 step by step"
)]
pub fn legalize_macros(
    m: &PlaceModel,
    x: &[f64],
    y: &[f64],
    grid: usize,
    knobs: &MlgKnobs,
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
                let l = net_len(m, net as usize, &a.x, &a.y);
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
