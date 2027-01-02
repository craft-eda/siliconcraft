//! The electrostatic density model: bins, charges, the potential and field, and overflow.
//!
//! ePlace15 (Lu et al., ACM TODAES 2015) treats every object as a charge whose quantity is its
//! area, the density map as a charge density, and the density penalty as the potential energy
//! of the system (section 3.2, Eq. 14: `N = 1/2 sum q_i psi_i`). The objective is
//! `W + lambda N` (Eq. 15) and the density part of its gradient on object `i` is
//! `-lambda q_i xi_i` (Eq. 16), with `xi` the electric field.
//!
//! # The grid
//!
//! The core (the bounding box of the rows, `PlaceModel::region`) is cut into `m` by `m` bins of
//! `bw` by `bh`; they are not square when the core is not. The first index of a map is the bin
//! in `x`, the second in `y`: bin `(ix, iy)` is element `ix * m + iy`. `m` is a power of two.
//! ePlace15 section 6.1 (p. A:21) sets the dimension from the number of cells and fillers `n'`:
//! "we set `m = ceil(log2 sqrt(n'))` and upper-bound `m` by 1024". As printed that is an
//! exponent; the text says `m` is a power of two, so `m` is `2^ceil(log2 sqrt(n'))`, the smallest
//! power of two with `m^2 >= n'` ([`bins_for`]). The cap is the knob `bins_max` (default 1024).
//! The smallest grid is 2 by 2.
//!
//! # Charges
//!
//! - Movable objects and fillers: the area of the object in each bin it overlaps, with local
//!   smoothing (ePlace15 section 4.5, Eq. 25 and the text after it, pp. A:15 and A:16): an
//!   object narrower than a bin is widened to the bin width and its density lowered by the
//!   ratio, so its area is kept; the same on the height. The widened box is centred on the
//!   object. Its area in a bin is `overlap_x * overlap_y * density`. The charge of a movable
//!   macro (an object taller than a row, the rule of the fillers) is also scaled by `rho_t`:
//!   ePlace15 p. A:9 scales "each fixed or movable large macro" to the target density, so a
//!   macro and the cells around it are at the same density at equilibrium.
//! - Fixed objects and dark nodes: ePlace15 section 3.2 (p. A:8) models every part of the
//!   region outside the placement regions as a dark node, a fixed charge, and scales the area
//!   of every fixed or dark node by the target density `rho_t` (p. A:9) so that cells fill the
//!   whitespace to `rho_t` and no force is left at a macro. The row segments of the model are
//!   free of fixed objects and hard placement blockages, so every part of the core outside the
//!   segments (a gap between rows, a blockage, a fixed object) is one fixed charge of density
//!   `rho_t` times the share of the bin that no segment covers. It is computed once.
//!
//! - A shape ([`Density::set_shape`]) gives each bin a factor `s_b` on the target density (the
//!   routability passes lower it under congested tiles; `NTUplace4dr`, TCAD 2018, Eq. 1 and 2, caps
//!   the area of bin `b` at `t_b` times its free area). The total density at equilibrium is the
//!   same in every bin, so the fixed charge of bin `b` is `rho_t (s_max - s_b c_b)` with `c_b`
//!   the share covered by rows: the cells and fillers then take `rho_t s_b c_b` of it. With
//!   all `s_b` 1 this is the charge above, and without a shape the code path is the integer one
//!   above bit for bit. The capacity of a block in the overflow is the sum of `rho_t s_b c_b`
//!   over its bins, so a bin no row covers adds none; the flat capacity `rho_t` per bin is kept
//!   as it was, so a shape of ones differs from no shape in the bins that rows cover in part.
//!
//! Charges are added in fixed point ([`CHARGE_SCALE`], a bin area is the unit), so the map does
//! not depend on the order of the additions: the threads add into one `FixedAccum`.
//!
//! # Potential and field
//!
//! The density `rho` (area share of a bin, fixed charge included) is expanded in cosines. With
//! `A = dct2(rho)`, `A[0][0] = 0` (the direct-current term, ePlace15 section 3.2 and Eq. 21
//! with `u = v = 0`), `wu = pi u / (m bw)` and `wv = pi v / (m bh)` in physical units:
//!
//! - `psi = idct2(A / (wu^2 + wv^2))` (Eq. 23),
//! - `xi_x = idxst_idct(A wu / (wu^2 + wv^2))` and `xi_y = idct_idxst(A wv / (wu^2 + wv^2))`
//!   (Eq. 24),
//!
//! which solve `laplace psi = -rho` with zero normal field on the boundary (Eqs. 17 to 20). The
//! transforms are [`Spectral`]; see its page for `wu = pi u / m` per bin and the scale. With the
//! physical frequencies the field is per unit length in `x` and in `y` separately, so a core
//! that is not square needs no further factor. [`Density::field`] returns `N = 1/2 sum_b
//! rho_b psi_b bw bh` (Eq. 14 over the bins). The gradient of object `i` is `-sum_b q_ib xi_b`,
//! the field averaged over the bins it covers, weighted by the charge it has there (Eq. 16),
//! gathered in bin order. A fixed object has gradient 0.
//!
//! # Overflow
//!
//! ePlace15 Eq. 37 (p. A:22): `tau = sum_b max(rho'_b - rho_t, 0) A_b / sum_i A_i` with
//! `rho'_b` the density of the movable cells only (fillers and fixed charges left out) and
//! `A_i` their areas. The text at Eq. 37 says the stop is the overflow of Eq. 41 (p. A:28),
//! the same sum on the bins of the ISPD 2006 contest, ten placement row heights square. There
//! is no term for fixed area in the bin capacity. Eq. 37 does not say whether `rho'_b` is the
//! smoothed density; we use the exact overlap of each object's rectangle with the bins, at its
//! true area; a macro is scaled by `rho_t` like its charge, so a legally placed macro adds no
//! overflow floor. Smoothing spreads a narrow object over two bins and so lowers the overflow
//! of a crowded bin, which could stop the solver before the cells are spread.
//!
//! On the density grid Eq. 37 cannot reach the stop below `rho_t` 1: a bin is often smaller
//! than a cell (the power of two of the bin count makes a bin up to four times smaller than
//! the average object over `rho_t`), and a bin inside a cell is at density 1 whatever the
//! placement. A legal placement at `rho_t` 0.6 with its white space spread evenly has an
//! overflow of 0.23 on the 256 by 256 bins of a design of 17 000 cells (design page
//! `global-placement`). The overflow is therefore the larger of two sums, each over the
//! movable area:
//!
//! - Eq. 37 on the density grid with the capacity 1 (`rho_t` 1): no bin is more than full;
//! - Eq. 41 with `rho_t`: the bins are blocks of `gx` by `gy` density bins, the fewest that
//!   span `overflow_bin_rows` row heights (ten, the contest bin) on each axis; the last block
//!   of an axis takes the rest.
//!
//! At `rho_t` 1 the second sum is never above the first (the excess of a block is at most the
//! sum of the excesses of its bins, exactly in the integers of the map), so `tau` is Eq. 37 bit
//! for bit. A block holds whole bins, so its sum is exact. With `rho_t` below 1 the macro part
//! of the first sum can hide an overlap of a cell on a macro of up to `1 - rho_t` of a bin; the
//! second sum sees it.
//!
//! No code of another placer was read for this module.

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::many_single_char_names,
    reason = "bin indices come from clamped f64 positions; sizes and areas are widened to f64; \
              the letters of the equations"
)]

use std::f64::consts::PI;

use craft_api::diag::Diagnostic;
use craft_kernel::{FixedAccum, FixedScale, for_chunks_mut, tree_reduce};

use crate::codes::{NON_FINITE_DENSITY_POS, OVER_CAPACITY, TOO_MANY_CHARGES};
use crate::gp::GpState;
use crate::gp::filler::FillerPlan;
use crate::gp::spectral::Spectral;
use crate::knobs::GlobalKnobs;
use crate::model::{PlaceModel, Segment};

/// Fractional bits of the charge map. One object adds at most 1 (a share of a bin) to a bin.
pub const CHARGE_FRAC_BITS: u32 = 31;

/// The fixed-point scale of the charge map: a share of a bin in steps of `2^-31`.
pub const CHARGE_SCALE: FixedScale = match FixedScale::new(CHARGE_FRAC_BITS) {
    Some(s) => s,
    None => panic!("CHARGE_FRAC_BITS is at most 62"),
};

/// The most movable objects plus fillers the map takes. A bin holds at most one unit from each
/// object and one from the fixed charge, so the sum is at most `(MAX_OBJECTS + 1) * 2^31`, which
/// is below `i64::MAX`.
pub const MAX_OBJECTS: usize = ((i64::MAX >> CHARGE_FRAC_BITS) - 1) as usize;

/// The objects of a task: a task is this many objects (the cut does not change a bit).
const GRAIN: usize = 256;

/// `PLC0314` when `n` movable objects and fillers are more than [`MAX_OBJECTS`].
///
/// # Errors
///
/// `PLC0314`.
pub fn check_count(n: usize) -> Result<(), Diagnostic> {
    if n > MAX_OBJECTS {
        return Err(Diagnostic::new(
            TOO_MANY_CHARGES,
            format!("{n} movable objects and fillers; the charge map takes at most {MAX_OBJECTS}"),
        ));
    }
    Ok(())
}

/// The bin count per side for `n` objects and fillers: the smallest power of two `m` with
/// `m^2 >= n` (ePlace15 section 6.1, p. A:21), at least 2 and at most `cap`.
#[must_use]
pub fn bins_for(n: usize, cap: usize) -> usize {
    let mut m = 2_usize;
    while m.saturating_mul(m) < n && m < cap {
        m *= 2;
    }
    m.min(cap)
}

/// The bin grid.
#[derive(Clone, Copy, Debug)]
struct Grid {
    m: usize,
    x0: f64,
    y0: f64,
    bw: f64,
    bh: f64,
}

impl Grid {
    /// The bins `first..=last` that the span `[lo, hi]` overlaps along an axis that starts at
    /// `o` with bins of size `b`, if any.
    fn span(&self, lo: f64, hi: f64, o: f64, b: f64) -> Option<(usize, usize)> {
        let (a, c) = ((lo - o) / b, (hi - o) / b);
        // The negated forms are false for NaN, which then gives no bin.
        if !(c > 0.0 && a < self.m as f64 && c > a) {
            return None;
        }
        let first = a.floor().max(0.0) as usize;
        let last = ((c.ceil() - 1.0).max(0.0) as usize).min(self.m - 1);
        Some((first.min(self.m - 1), last))
    }

    /// Calls `f(bin, area)` for the area of `[lx, hx] x [ly, hy]` in every bin it overlaps, in
    /// bin order (`x` ascending, then `y`).
    fn each(&self, (lx, hx): (f64, f64), (ly, hy): (f64, f64), mut f: impl FnMut(usize, f64)) {
        let Some((i0, i1)) = self.span(lx, hx, self.x0, self.bw) else {
            return;
        };
        let Some((j0, j1)) = self.span(ly, hy, self.y0, self.bh) else {
            return;
        };
        for ix in i0..=i1 {
            let ox =
                hx.min(self.x0 + (ix + 1) as f64 * self.bw) - lx.max(self.x0 + ix as f64 * self.bw);
            if ox <= 0.0 {
                continue;
            }
            for iy in j0..=j1 {
                let oy = hy.min(self.y0 + (iy + 1) as f64 * self.bh)
                    - ly.max(self.y0 + iy as f64 * self.bh);
                if oy > 0.0 {
                    f(ix * self.m + iy, ox * oy);
                }
            }
        }
    }

    /// The smoothed box of an object of size `w` by `h` at the lower-left corner `(x, y)`:
    /// the spans in `x` and `y` and the density factor (ePlace15 Eq. 25 and its text).
    fn smoothed(&self, x: f64, y: f64, w: f64, h: f64) -> ((f64, f64), (f64, f64), f64) {
        let (w2, h2) = (w.max(self.bw), h.max(self.bh));
        let (cx, cy) = (x + w / 2.0, y + h / 2.0);
        (
            (cx - w2 / 2.0, cx + w2 / 2.0),
            (cy - h2 / 2.0, cy + h2 / 2.0),
            (w * h) / (w2 * h2),
        )
    }
}

/// The fewest bins of size `bin` that span `rows` rows of height `row_h`, from 1 to `bins`.
fn block(rows: usize, row_h: i32, bin: f64, bins: usize) -> usize {
    let span = rows as f64 * f64::from(row_h);
    if !(bin > 0.0 && span > 0.0) {
        return 1;
    }
    ((span / bin).ceil() as usize).clamp(1, bins)
}

/// Calls `f(i)` for `i` in `0..n` on the pool, in tasks of [`GRAIN`]. `craft-kernel` has no index
/// parallel loop without output, and `try_map` allocates a `Diagnostic` slot per item, so this
/// runs `for_chunks_mut` over a byte per item.
fn for_each(n: usize, f: impl Fn(usize) + Sync) {
    let mut idle = vec![0_u8; n];
    for_chunks_mut(&mut idle, GRAIN, |start, chunk| {
        for k in 0..chunk.len() {
            f(start + k);
        }
    });
}

/// What the coefficients of a map are for.
#[derive(Clone, Copy)]
enum Part {
    /// `a / (wu^2 + wv^2)`, Eq. 23.
    Potential,
    /// `a wu / (wu^2 + wv^2)`, Eq. 24.
    FieldX,
    /// `a wv / (wu^2 + wv^2)`, Eq. 24.
    FieldY,
}

/// The coefficients of `part` from the cosine coefficients `a` of an `m` by `m` map, with the
/// frequencies `wu = su u` and `wv = sv v` (physical units). The term `u = v = 0` is 0.
fn coefficients(a: &[f64], m: usize, (su, sv): (f64, f64), part: Part) -> Vec<f64> {
    let mut out = vec![0.0; m * m];
    for_chunks_mut(&mut out, m, |start, row| {
        let u = start / m;
        let wu = su * u as f64;
        for (v, o) in row.iter_mut().enumerate() {
            let wv = sv * v as f64;
            let k = wu * wu + wv * wv;
            *o = if k > 0.0 {
                let c = a[u * m + v] / k;
                match part {
                    Part::Potential => c,
                    Part::FieldX => c * wu,
                    Part::FieldY => c * wv,
                }
            } else {
                0.0
            };
        }
    });
    out
}

/// The electrostatic density model of a placement: the grid, the charges and the solution.
pub struct Density {
    grid: Grid,
    target: f64,
    spectral: Spectral,
    /// Size of every object and filler; a fixed object has size 0 and carries no charge.
    w: Vec<f64>,
    h: Vec<f64>,
    /// The factor on the charge of an object: `rho_t` for a movable macro (an object taller than
    /// a row, ePlace15 p. A:9), else 1.
    gain: Vec<f64>,
    movable_area: f64,
    /// The size of every object before any routability inflation: the true size, or the one
    /// grown by the pin density area adjustment ([`crate::gp::pin_density`]).
    base: Vec<(f64, f64)>,
    /// The area of the movable objects at their base sizes, `A_m`, and the whitespace `A_ws`
    /// of the plan, which the budget and the target density of the routability passes read.
    base_area: f64,
    whitespace: f64,
    /// The number of objects of the model (the fillers come after them) and the size of a
    /// filler at the plan.
    objects: usize,
    filler_size: (f64, f64),
    /// The fillers that carry charge (the first ones of the plan; the others were removed).
    fillers_live: usize,
    /// Half the growth of the width and height of each object under [`Density::inflate`]
    /// (the grown box keeps its centre); `None` until the first inflation.
    grow: Option<Vec<[f64; 2]>>,
    /// The density bins per overflow block in `x` and in `y` (see the module docs).
    group: (usize, usize),
    /// The fixed and dark charge, in shares of a bin ([`CHARGE_SCALE`]).
    fixed: Vec<i64>,
    /// The share of each bin that the row segments cover, in shares of a bin
    /// ([`CHARGE_SCALE`]).
    cover: Vec<i64>,
    /// The factor on the target density of each bin ([`Density::set_shape`]); empty for the same
    /// target in every bin.
    shape: Vec<f64>,
    /// The smoothed movable charge, the filler charge and the unsmoothed movable area of the
    /// last [`Density::charge`], in shares of a bin.
    mov: Vec<i64>,
    raw: Vec<i64>,
    fill: Vec<i64>,
    psi: Vec<f64>,
    ex: Vec<f64>,
    ey: Vec<f64>,
}

impl Density {
    /// The model of `m` with the fillers of `plan`; the bin count is [`bins_for`] of the number
    /// of movable objects plus fillers, capped by `knobs.bins_max`.
    ///
    /// # Errors
    ///
    /// The knob errors of [`GlobalKnobs::check_density`], and `PLC0314`.
    pub fn new(m: &PlaceModel, plan: &FillerPlan, knobs: &GlobalKnobs) -> Result<Self, Diagnostic> {
        knobs.check_density()?;
        let movable = m.objs.movable.iter().filter(|&&b| b).count();
        Self::build(
            m,
            plan,
            knobs,
            bins_for(movable.saturating_add(plan.count), knobs.bins_max),
        )
    }

    /// The model with `bins` bins per side.
    ///
    /// # Errors
    ///
    /// The knob errors of [`GlobalKnobs::check_density`], `PLC0301` when `bins` is not a power
    /// of two in `2..=4096`, and `PLC0314`.
    pub fn with_bins(
        m: &PlaceModel,
        plan: &FillerPlan,
        knobs: &GlobalKnobs,
        bins: usize,
    ) -> Result<Self, Diagnostic> {
        knobs.check_density()?;
        Self::build(m, plan, knobs, bins)
    }

    /// [`Density::with_bins`] with the knobs already checked.
    fn build(
        m: &PlaceModel,
        plan: &FillerPlan,
        knobs: &GlobalKnobs,
        bins: usize,
    ) -> Result<Self, Diagnostic> {
        let spectral = Spectral::new(bins)?;
        let n = m.objs.len();
        let movable = m.objs.movable.iter().filter(|&&b| b).count();
        check_count(movable.saturating_add(plan.count))?;
        let grid = Grid {
            m: bins,
            x0: f64::from(m.region.lo.x),
            y0: f64::from(m.region.lo.y),
            bw: m.region.width() as f64 / bins as f64,
            bh: m.region.height() as f64 / bins as f64,
        };
        let mut w = vec![0.0; n + plan.count];
        let mut h = vec![0.0; n + plan.count];
        let mut gain = vec![1.0; n + plan.count];
        let mut movable_area = 0.0;
        let base = crate::gp::pin_density::sizes(m, knobs);
        let mut half = vec![[0.0; 2]; n];
        let mut grown = false;
        for i in 0..n {
            if m.objs.movable[i] {
                let (ow, oh) = m.objs.size(i, m.objs.orient[i]);
                (w[i], h[i]) = base[i];
                half[i] = [(w[i] - f64::from(ow)) / 2.0, (h[i] - f64::from(oh)) / 2.0];
                grown |= half[i][0] != 0.0 || half[i][1] != 0.0;
                if m.objs.multi_row[i] {
                    gain[i] = knobs.target_density;
                }
                movable_area += w[i] * h[i];
            }
        }
        for f in n..n + plan.count {
            (w[f], h[f]) = (plan.w, plan.h);
        }
        let cells = bins * bins;
        let group = (
            block(knobs.overflow_bin_rows, m.rows.height, grid.bw, bins),
            block(knobs.overflow_bin_rows, m.rows.height, grid.bh, bins),
        );
        let mut d = Self {
            grid,
            group,
            target: knobs.target_density,
            spectral,
            w,
            h,
            gain,
            movable_area,
            base,
            base_area: movable_area,
            whitespace: plan.whitespace,
            objects: n,
            filler_size: (plan.w, plan.h),
            fillers_live: plan.count,
            grow: grown.then_some(half),
            fixed: Vec::new(),
            cover: Vec::new(),
            shape: Vec::new(),
            mov: vec![0; cells],
            raw: vec![0; cells],
            fill: vec![0; cells],
            psi: vec![0.0; cells],
            ex: vec![0.0; cells],
            ey: vec![0.0; cells],
        };
        d.cover = d.cover_of(&m.rows.segments, m.rows.height);
        d.fixed = d.dark_charge();
        Ok(d)
    }

    /// Replaces the fixed and dark charge by that of the row segments `segs` (the segments of
    /// the model cut at more blockages). The movable charge is not touched. The fillers keep
    /// their count (they are not planned again), so the whitespace may only shrink to what the
    /// movable area still fits in.
    ///
    /// # Errors
    /// `PLC0311` when the movable area is over `rho_t` times the area of `segs`.
    pub fn recut(&mut self, segs: &[Segment], row_h: i32) -> Result<(), Diagnostic> {
        let ws: f64 = segs
            .iter()
            .map(|s| f64::from(s.x_hi - s.x_lo) * f64::from(row_h))
            .sum();
        let cap = self.target * ws;
        if self.movable_area > cap {
            return Err(Diagnostic::new(
                OVER_CAPACITY,
                format!(
                    "movable area {} is over the capacity {cap}: target density {} times whitespace {ws} (square DBU) after the blockages added once the macros are placed",
                    self.movable_area, self.target
                ),
            ));
        }
        self.cover = self.cover_of(segs, row_h);
        self.fixed = self.dark_charge();
        Ok(())
    }

    /// The share of each bin that the row segments cover.
    fn cover_of(&self, segs: &[Segment], row_h: i32) -> Vec<i64> {
        let cells = self.grid.m * self.grid.m;
        let cover = FixedAccum::new(cells);
        let unit = self.grid.bw * self.grid.bh;
        for_each(segs.len(), |k| {
            let s = &segs[k];
            let xs = (f64::from(s.x_lo), f64::from(s.x_hi));
            let ys = (f64::from(s.y), f64::from(s.y) + f64::from(row_h));
            self.grid.each(xs, ys, |b, a| {
                if let Some(v) = CHARGE_SCALE.to_fixed((a / unit).min(1.0)) {
                    cover.add(b, v);
                }
            });
        });
        cover.into_vec()
    }

    /// The fixed and dark charge: `rho_t` times the share of each bin that no row segment
    /// covers (ePlace15 section 3.2, dark nodes and density scaling). With a shape
    /// ([`Density::set_shape`]) the target of bin `b` is `rho_t s_b` and the charge is
    /// `rho_t (s_max - s_b c_b)` with `c_b` the covered share: the total density at equilibrium
    /// is `rho_t s_max` in every bin, so the cells and fillers take `rho_t s_b c_b` of bin `b`.
    /// Without a shape `s_b` is 1 and this is `rho_t (1 - c_b)`.
    fn dark_charge(&self) -> Vec<i64> {
        let one = i128::from(CHARGE_SCALE.to_fixed(1.0).unwrap_or(0));
        let t = i128::from(CHARGE_SCALE.to_fixed(self.target).unwrap_or(0));
        if self.shape.is_empty() {
            return self
                .cover
                .iter()
                .map(|&c| {
                    let free = one - i128::from(c).min(one);
                    i64::try_from(free * t / one.max(1)).unwrap_or(0)
                })
                .collect();
        }
        let top = self.shape.iter().copied().fold(0.0_f64, f64::max);
        let mut out = vec![0_i64; self.cover.len()];
        for_chunks_mut(&mut out, GRAIN, |start, chunk| {
            for (k, o) in chunk.iter_mut().enumerate() {
                let c = CHARGE_SCALE.to_f64(self.cover[start + k]).min(1.0);
                let v = self.target * (top - self.shape[start + k] * c);
                *o = CHARGE_SCALE.to_fixed(v.max(0.0)).unwrap_or(0);
            }
        });
        out
    }

    /// Sets the factor on the target density of every bin to `shape` (one entry per bin, in the
    /// order of the maps; empty for the same target in every bin) and takes the dark charge and
    /// the capacity of the overflow at it again. The caller keeps the sum of `shape[b] * cover[b]`
    /// equal to that of `cover` ([`Density::cover`]), so the fillers still fill the whitespace to
    /// the target density.
    ///
    /// # Panics
    ///
    /// When `shape` is neither empty nor of one entry per bin.
    pub fn set_shape(&mut self, shape: &[f64]) {
        assert!(
            shape.is_empty() || shape.len() == self.cover.len(),
            "one factor per bin"
        );
        self.shape = shape.to_vec();
        self.fixed = self.dark_charge();
    }

    /// The factor on the target density of every bin; empty when it is the same in every bin.
    #[must_use]
    pub fn shape(&self) -> &[f64] {
        &self.shape
    }

    /// The share of each bin that the row segments cover, in the order of the maps.
    #[must_use]
    pub fn cover(&self) -> Vec<f64> {
        self.cover
            .iter()
            .map(|&c| CHARGE_SCALE.to_f64(c).min(1.0))
            .collect()
    }

    /// The centre of bin `b` (the order of the maps).
    #[must_use]
    pub fn bin_centre(&self, b: usize) -> (f64, f64) {
        let (ix, iy) = (b / self.grid.m, b % self.grid.m);
        (
            self.grid.x0 + (ix as f64 + 0.5) * self.grid.bw,
            self.grid.y0 + (iy as f64 + 0.5) * self.grid.bh,
        )
    }

    /// The bin of the maps that holds the point `(x, y)`; a point outside the grid gives the
    /// nearest bin.
    #[must_use]
    pub fn bin_at(&self, x: f64, y: f64) -> usize {
        let g = &self.grid;
        let last = g.m.saturating_sub(1);
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "floored, at least 0 and clamped to the grid"
        )]
        let at = |v: f64, o: f64, b: f64| (((v - o) / b).floor().max(0.0) as usize).min(last);
        at(x, g.x0, g.bw) * g.m + at(y, g.y0, g.bh)
    }

    /// The lower-left corner of the charge box of object `i`: its position, moved back by half
    /// the growth of an inflated object so the grown box keeps the centre.
    fn origin(&self, st: &GpState, i: usize) -> (f64, f64) {
        match self.grow.as_ref().and_then(|g| g.get(i)) {
            Some(g) => (st.x[i] - g[0], st.y[i] - g[1]),
            None => (st.x[i], st.y[i]),
        }
    }

    /// The current width and height of object or filler `i` (inflated sizes included).
    #[must_use]
    pub fn size(&self, i: usize) -> (f64, f64) {
        (self.w[i], self.h[i])
    }

    /// The size of object `i` before any routability inflation (the pin density adjustment
    /// included), which the ratios of [`Density::inflate`] are relative to.
    #[must_use]
    pub fn base_size(&self, i: usize) -> (f64, f64) {
        self.base[i]
    }

    /// The whitespace `A_ws` of the plan.
    #[must_use]
    pub fn whitespace(&self) -> f64 {
        self.whitespace
    }

    /// The area of the movable objects at their base sizes (the pin density adjustment
    /// included), before any inflation.
    #[must_use]
    pub fn base_area(&self) -> f64 {
        self.base_area
    }

    /// The area of the movable objects at their current (inflated) sizes.
    #[must_use]
    pub fn movable_area(&self) -> f64 {
        self.movable_area
    }

    /// The target density `rho_t` in force.
    #[must_use]
    pub fn target(&self) -> f64 {
        self.target
    }

    /// The area of one filler at the plan.
    #[must_use]
    pub fn filler_area_one(&self) -> f64 {
        self.filler_size.0 * self.filler_size.1
    }

    /// The number of fillers of the plan, and the number that carry charge now.
    #[must_use]
    pub fn fillers(&self) -> (usize, usize) {
        (self.w.len() - self.objects, self.fillers_live)
    }

    /// Keeps the first `live` fillers and removes the others: a removed filler has size 0, so
    /// it has no charge and no force and its position stays where it is, and the variable list
    /// of the solver does not change. `live` above the plan is the plan.
    pub fn set_fillers(&mut self, live: usize) {
        let total = self.w.len() - self.objects;
        let live = live.min(total);
        let (fw, fh) = self.filler_size;
        let n = self.objects;
        for_chunks_mut(&mut self.w[n..], GRAIN, |start, chunk| {
            for (k, o) in chunk.iter_mut().enumerate() {
                *o = if start + k < live { fw } else { 0.0 };
            }
        });
        for_chunks_mut(&mut self.h[n..], GRAIN, |start, chunk| {
            for (k, o) in chunk.iter_mut().enumerate() {
                *o = if start + k < live { fh } else { 0.0 };
            }
        });
        self.fillers_live = live;
    }

    /// Sets the target density to `target` and takes the dark charge of the row segments at it
    /// again (the charge of the part of the core that no row covers is `rho_t` times its share
    /// of a bin; the shape of [`Density::set_shape`] stays).
    pub fn set_target(&mut self, target: f64) {
        self.target = target;
        self.fixed = self.dark_charge();
    }

    /// Sets the area of every movable object to its base area times `ratio[i]` (the sides by the
    /// square root; `ratio` has one entry per object of the model, 1 for no change). The fillers
    /// are the caller's ([`Density::set_fillers`]). A call replaces the last one: the ratios are
    /// relative to the base sizes. Returns the added area.
    ///
    /// # Panics
    ///
    /// When `ratio` does not have one entry per object of the model.
    pub fn inflate(&mut self, m: &PlaceModel, ratio: &[f64]) -> f64 {
        let n = self.objects;
        assert_eq!(ratio.len(), n, "one ratio per object");
        let mut half = self.grow.take().unwrap_or_else(|| vec![[0.0; 2]; n]);
        let mut add = vec![0.0; n];
        let mut sizes: Vec<[f64; 5]> = vec![[0.0; 5]; n];
        for_chunks_mut(&mut sizes, GRAIN, |start, chunk| {
            for (k, o) in chunk.iter_mut().enumerate() {
                let i = start + k;
                if !m.objs.movable[i] {
                    continue;
                }
                let (tw, th) = m.objs.size(i, m.objs.orient[i]);
                let (tw, th) = (f64::from(tw), f64::from(th));
                let (ow, oh) = self.base[i];
                let r = ratio[i].max(0.0);
                let s = libm::sqrt(r);
                *o = [
                    ow * s,
                    oh * s,
                    (ow * s - tw) / 2.0,
                    (oh * s - th) / 2.0,
                    ow * oh * (r - 1.0),
                ];
            }
        });
        // Fixed objects keep their size 0 and carry no charge.
        for_chunks_mut(&mut self.w[..n], GRAIN, |start, chunk| {
            for (k, o) in chunk.iter_mut().enumerate() {
                if m.objs.movable[start + k] {
                    *o = sizes[start + k][0];
                }
            }
        });
        for_chunks_mut(&mut self.h[..n], GRAIN, |start, chunk| {
            for (k, o) in chunk.iter_mut().enumerate() {
                if m.objs.movable[start + k] {
                    *o = sizes[start + k][1];
                }
            }
        });
        for_chunks_mut(&mut half, GRAIN, |start, chunk| {
            for (k, o) in chunk.iter_mut().enumerate() {
                *o = [sizes[start + k][2], sizes[start + k][3]];
            }
        });
        for_chunks_mut(&mut add, GRAIN, |start, chunk| {
            for (k, o) in chunk.iter_mut().enumerate() {
                *o = sizes[start + k][4];
            }
        });
        drop(sizes);
        let added =
            tree_reduce(&add, GRAIN, |c| c.iter().sum::<f64>(), |a, b| a + b).unwrap_or(0.0);
        self.grow = Some(half);
        self.movable_area = self.base_area + added;
        added
    }

    /// The bin count per side.
    #[must_use]
    pub fn bins(&self) -> usize {
        self.grid.m
    }

    /// The width and height of a bin.
    #[must_use]
    pub fn bin_size(&self) -> (f64, f64) {
        (self.grid.bw, self.grid.bh)
    }

    /// Adds the charge of every movable object and filler of `st` to the maps (the maps start
    /// empty), with the smoothing of ePlace15 Eq. 25.
    ///
    /// # Errors
    ///
    /// `PLC0313` when a position of a movable object or filler is not finite; the message names
    /// the lowest such object (movable objects first, then fillers).
    ///
    /// # Panics
    ///
    /// When `st` does not have one position per object and filler of `m`.
    pub fn charge(&mut self, m: &PlaceModel, st: &GpState) -> Result<(), Diagnostic> {
        assert_eq!(
            st.x.len(),
            self.w.len(),
            "one position per object and filler"
        );
        assert_eq!(st.y.len(), self.w.len());
        let live: Vec<usize> = st
            .movable
            .iter()
            .copied()
            .chain(st.fillers.clone())
            .collect();
        if let Some(&i) = live
            .iter()
            .find(|&&i| !(st.x[i].is_finite() && st.y[i].is_finite()))
        {
            return Err(Diagnostic::new(
                NON_FINITE_DENSITY_POS,
                format!(
                    "the position of {} (index {i}) is not finite: ({}, {})",
                    if i < st.fillers.start {
                        format!("object {}", m.objs.name[i])
                    } else {
                        format!("filler {}", i - st.fillers.start)
                    },
                    st.x[i],
                    st.y[i]
                ),
            ));
        }
        let cells = self.grid.m * self.grid.m;
        let (mov, fill, raw) = (
            FixedAccum::new(cells),
            FixedAccum::new(cells),
            FixedAccum::new(cells),
        );
        let first_filler = st.fillers.start;
        for_each(live.len(), |k| {
            let i = live[k];
            let (w, h) = (self.w[i], self.h[i]);
            if !(w > 0.0 && h > 0.0) {
                return;
            }
            let (ox, oy) = self.origin(st, i);
            let (xs, ys, d) = self.grid.smoothed(ox, oy, w, h);
            let unit = self.grid.bw * self.grid.bh;
            let acc = if i >= first_filler { &fill } else { &mov };
            let d = d * self.gain[i];
            self.grid.each(xs, ys, |b, a| {
                if let Some(v) = CHARGE_SCALE.to_fixed((a * d / unit).min(1.0)) {
                    acc.add(b, v);
                }
            });
            if i < first_filler {
                // The true area, for the overflow; a macro is scaled by rho_t like its charge.
                let (x, y) = (ox, oy);
                self.grid.each((x, x + w), (y, y + h), |b, a| {
                    if let Some(v) = CHARGE_SCALE.to_fixed((a * self.gain[i] / unit).min(1.0)) {
                        raw.add(b, v);
                    }
                });
            }
        });
        self.mov = mov.into_vec();
        self.fill = fill.into_vec();
        self.raw = raw.into_vec();
        Ok(())
    }

    /// The density of every bin: fixed, movable and filler charge.
    #[must_use]
    pub fn density(&self) -> Vec<f64> {
        let mut out = vec![0.0; self.fixed.len()];
        for_chunks_mut(&mut out, GRAIN, |start, chunk| {
            for (k, o) in chunk.iter_mut().enumerate() {
                let b = start + k;
                *o = CHARGE_SCALE.to_f64(self.fixed[b] + self.mov[b] + self.fill[b]);
            }
        });
        out
    }

    /// The density of the fixed and dark charge alone.
    #[must_use]
    #[doc(hidden)]
    pub fn fixed_density(&self) -> Vec<f64> {
        self.fixed.iter().map(|&v| CHARGE_SCALE.to_f64(v)).collect()
    }

    /// The density of the movable objects alone (the fillers left out).
    #[must_use]
    #[doc(hidden)]
    pub fn movable_density(&self) -> Vec<f64> {
        self.mov.iter().map(|&v| CHARGE_SCALE.to_f64(v)).collect()
    }

    /// The potential of the last [`Density::field`]; empty after a [`Density::field_only`].
    #[must_use]
    pub fn potential(&self) -> &[f64] {
        &self.psi
    }

    /// The `x` component of the field of the last [`Density::field`] (`-d psi / dx`).
    #[must_use]
    #[doc(hidden)]
    pub fn field_x(&self) -> &[f64] {
        &self.ex
    }

    /// The `y` component of the field of the last [`Density::field`] (`-d psi / dy`).
    #[must_use]
    #[doc(hidden)]
    pub fn field_y(&self) -> &[f64] {
        &self.ey
    }

    /// Solves for the potential and the field of the charge of the last [`Density::charge`]
    /// (ePlace15 Eqs. 21, 23 and 24, see the module docs) and returns the energy
    /// `N = 1/2 sum_b rho_b psi_b bw bh` (Eq. 14).
    pub fn field(&mut self) -> f64 {
        let m = self.grid.m;
        let (rho, a, s) = self.spectrum();
        let mut psi = coefficients(&a, m, s, Part::Potential);
        self.spectral.idct2(&mut psi);
        self.field_xy(&a, s);
        let unit = self.grid.bw * self.grid.bh;
        let mut sum = 0.0;
        for b in 0..m * m {
            sum += rho[b] * psi[b];
        }
        self.psi = psi;
        0.5 * sum * unit
    }

    /// [`Density::field`] without the potential and the energy: the solve of the descent, which
    /// reads the field only. The field is bit for bit that of [`Density::field`]; the potential
    /// of the last [`Density::field`] is dropped (empty until the next one).
    pub fn field_only(&mut self) {
        let (_, a, s) = self.spectrum();
        self.field_xy(&a, s);
        self.psi = Vec::new();
    }

    /// The density of every bin, its cosine coefficients (with the term 0 zeroed) and the
    /// frequency steps `(sx, sy)`.
    fn spectrum(&self) -> (Vec<f64>, Vec<f64>, (f64, f64)) {
        let m = self.grid.m;
        let rho = self.density();
        let mut a = rho.clone();
        self.spectral.dct2(&mut a);
        a[0] = 0.0;
        let s = (
            PI / (m as f64 * self.grid.bw),
            PI / (m as f64 * self.grid.bh),
        );
        (rho, a, s)
    }

    /// The field components of the coefficients `a`.
    fn field_xy(&mut self, a: &[f64], s: (f64, f64)) {
        let m = self.grid.m;
        let mut ex = coefficients(a, m, s, Part::FieldX);
        let mut ey = coefficients(a, m, s, Part::FieldY);
        self.spectral.idxst_idct(&mut ex);
        self.spectral.idct_idxst(&mut ey);
        (self.ex, self.ey) = (ex, ey);
    }

    /// The density gradient of every object and filler: `-sum_b q_ib xi_b` over its bins, in
    /// bin order, with `q_ib` its smoothed area in bin `b` (ePlace15 Eq. 16). Fixed objects get
    /// `[0, 0]`. The gradient is that of `N` alone; the caller owns `lambda`. It reads the
    /// field of the last [`Density::field`].
    ///
    /// # Panics
    ///
    /// When `st` or `grad` does not have one entry per object and filler of the model.
    pub fn gradient(&self, st: &GpState, grad: &mut [[f64; 2]]) {
        assert!(
            st.x.len() == self.w.len() && st.y.len() == self.w.len() && grad.len() == self.w.len(),
            "one position and one gradient entry per object and filler"
        );
        for_chunks_mut(grad, GRAIN, |start, chunk| {
            for (k, g) in chunk.iter_mut().enumerate() {
                let i = start + k;
                *g = [0.0, 0.0];
                let (w, h) = (self.w[i], self.h[i]);
                if !(w > 0.0 && h > 0.0) {
                    continue;
                }
                let (ox, oy) = self.origin(st, i);
                let (xs, ys, d) = self.grid.smoothed(ox, oy, w, h);
                let d = d * self.gain[i];
                let (mut gx, mut gy) = (0.0, 0.0);
                self.grid.each(xs, ys, |b, a| {
                    gx += a * d * self.ex[b];
                    gy += a * d * self.ey[b];
                });
                *g = [-gx, -gy];
            }
        });
    }

    /// The density overflow `tau` of the last [`Density::charge`]: the larger of ePlace15
    /// Eq. 37 on the bins with the capacity 1 and Eq. 41 on the blocks of
    /// [`Density::overflow_blocks`] with the capacity `rho_t` (module docs), each the excess
    /// summed in fixed point, times the bin area, over the movable area. 0 before any charge or
    /// without movable area.
    #[must_use]
    pub fn overflow(&self) -> f64 {
        let (bins, blocks) = self.overflow_parts();
        bins.max(blocks)
    }

    /// The two sums of [`Density::overflow`]: Eq. 37 on the bins with the capacity 1, and
    /// Eq. 41 on the blocks with the capacity `rho_t`.
    #[must_use]
    pub fn overflow_parts(&self) -> (f64, f64) {
        if self.movable_area <= 0.0 {
            return (0.0, 0.0);
        }
        let one = i128::from(CHARGE_SCALE.to_fixed(1.0).unwrap_or(0));
        let t = i128::from(CHARGE_SCALE.to_fixed(self.target).unwrap_or(0));
        let fine: i128 = self.raw.iter().map(|&v| (i128::from(v) - one).max(0)).sum();
        let m = self.grid.m;
        let (gx, gy) = self.group;
        let (cx, cy) = (m.div_ceil(gx), m.div_ceil(gy));
        // One task per column of blocks; the excess of each block is an integer, so the sum
        // does not depend on the order.
        let mut col = vec![0_i128; cx];
        for_chunks_mut(&mut col, 1, |bx, out| {
            let xs = bx * gx..((bx + 1) * gx).min(m);
            let mut excess = 0_i128;
            for by in 0..cy {
                let ys = by * gy..((by + 1) * gy).min(m);
                let mut sum = 0_i128;
                for ix in xs.clone() {
                    for iy in ys.clone() {
                        sum += i128::from(self.raw[ix * m + iy]);
                    }
                }
                // At most `bins_max` squared bins, far inside i128.
                let cap = if self.shape.is_empty() {
                    let n = i128::try_from(xs.len() * ys.len()).unwrap_or(0);
                    t * n
                } else {
                    let mut cap = 0_i128;
                    for ix in xs.clone() {
                        for iy in ys.clone() {
                            let c = CHARGE_SCALE.to_f64(self.cover[ix * m + iy]).min(1.0);
                            let v = self.target * self.shape[ix * m + iy] * c;
                            cap += i128::from(CHARGE_SCALE.to_fixed(v).unwrap_or(0));
                        }
                    }
                    cap
                };
                excess += (sum - cap).max(0);
            }
            out[0] = excess;
        });
        let coarse: i128 = col.iter().sum();
        let share = |e: i128| {
            e as f64 * CHARGE_SCALE.to_f64(1) * self.grid.bw * self.grid.bh / self.movable_area
        };
        (share(fine), share(coarse))
    }

    /// The density bins per overflow block in `x` and in `y`.
    #[must_use]
    pub fn overflow_blocks(&self) -> (usize, usize) {
        self.group
    }
}
