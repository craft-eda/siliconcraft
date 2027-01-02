//! Filler cells: the area that fills the whitespace to the target density.
//!
//! The target density `rho_t` is below what the movable cells fill when the whitespace is
//! larger than `A_m / rho_t`, and an even density would then spread the cells apart and
//! lengthen the wires. ePlace15 (section 3.2, p. A:8) adds equally sized, movable, pinless
//! fillers whose total area is
//!
//! `A_fc = rho_t A_ws - A_m` (Eq. 13)
//!
//! with `A_ws` the whitespace and `A_m` the area of the movable cells. Their size is the average
//! size of the mid 80 percent of the movable cells: the top and bottom 10 percent by area are
//! dropped as noise (same page). ePlaceMS15 (section III, p. 3) takes the average physical
//! dimensions of all the standard cells for a design with macros, so a movable object taller
//! than a row counts as a macro here and is left out of the average (it stays in `A_m`).
//!
//! # Our choices
//!
//! - The whitespace is the area of the row segments (`PlaceModel::rows`), which are free of
//!   fixed objects and hard placement blockages.
//! - The paper gives the total area; the count is `round(A_fc / A_i)`, the nearest whole filler.
//! - The trim drops `floor(trim * n)` cells at each end of the area order (ties by object
//!   index), `n` the number of standard cells, and keeps at least one.
//! - The count is bounded by a memory guard (proposed, not from the paper): at most
//!   [`FILLERS_PER_OBJECT`] (64) fillers per object of the model, movable and fixed. The ISPD 2005
//!   suite at `rho_t` 1 needs at most 2.84 (adaptec4, 1409147 fillers for 496045 objects;
//!   `ispd2005_filler_counts` measures all eight), so 64 leaves a wide margin and still stops a core of 1e9 fillers from allocating
//!   tens of gigabytes. A larger count is `PLC0315`, raised before anything is allocated, with
//!   the number requested.
//! - A movable macro's charge is scaled by `rho_t` (ePlace15 p. A:9, see `density`), so Eq. 13
//!   uses `A_m - (1 - rho_t) A_macro`, which keeps the total charge `rho_t A_ws`.
//! - The width and the height of a filler are the means of the kept cells' widths and heights.
//! - A filler starts at a uniform random position of the core, the lower-left corner drawn
//!   from `[x0, x1 - w] x [y0, y1 - h]`, in filler order, `x` before `y`, from the stream the
//!   caller passes (`Env::rng(TaskKey(0))`).
//!
//! No code of another placer was read for this module.

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "areas to f64; a filler count is bounded before the cast"
)]

use craft_api::diag::Diagnostic;
use craft_core::geom::Rect;
use craft_kernel::Rng;

use crate::codes::{OVER_CAPACITY, TOO_MANY_FILLERS};
use crate::gp::GpState;
use crate::knobs::GlobalKnobs;
use crate::model::PlaceModel;

/// The most fillers per object of the model (movable and fixed) that [`plan`] accepts: a memory
/// guard, proposed, see the module docs.
pub const FILLERS_PER_OBJECT: usize = 64;

/// The target density taken when none is given: 0.60, the `PLACE_DENSITY` of the sky130 HD and
/// ASAP7 platforms of the open reference flow.
pub const DEFAULT_DENSITY: f64 = 0.6;

/// The density the default rule gives `m`, and the uniform density it read: the movable area
/// over the whitespace (the lower bound of the density that places the cells at all). The rule is
/// [`DEFAULT_DENSITY`], raised to the uniform density plus 0.01 (the reference flow adds the
/// same 0.01 to its lower bound), at most 1.
#[must_use]
pub fn default_density(m: &PlaceModel) -> (f64, f64) {
    let ws: f64 = m
        .rows
        .segments
        .iter()
        .map(|s| f64::from(s.x_hi - s.x_lo) * f64::from(m.rows.height))
        .sum();
    let movable: f64 = (0..m.objs.len())
        .filter(|&i| m.objs.movable[i])
        .map(|i| {
            let (w, h) = m.objs.size(i, m.objs.orient[i]);
            f64::from(w) * f64::from(h)
        })
        .sum();
    let uniform = if ws > 0.0 { movable / ws } else { 1.0 };
    ((uniform + 0.01).clamp(DEFAULT_DENSITY, 1.0), uniform)
}

/// The fillers: their size and count, and the areas they come from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FillerPlan {
    /// The width of a filler.
    pub w: f64,
    /// The height of a filler.
    pub h: f64,
    /// The number of fillers.
    pub count: usize,
    /// The area of all movable objects, `A_m`.
    pub movable_area: f64,
    /// The whitespace, `A_ws`: the area of the row segments.
    pub whitespace: f64,
}

/// Plans the fillers of a model.
///
/// # Errors
///
/// - `PLC0312` for a knob out of range (see [`GlobalKnobs::check_density`]).
/// - `PLC0311` when `A_m > rho_t A_ws`.
/// - `PLC0315` when the count is above the bound (see the module docs).
#[allow(
    clippy::many_single_char_names,
    reason = "the letters of the equations"
)]
pub fn plan(m: &PlaceModel, k: &GlobalKnobs) -> Result<FillerPlan, Diagnostic> {
    k.check_density()?;
    // The size the density model gives each object: the true size, or the one grown by the pin
    // density adjustment (whole database units).
    let sz = crate::gp::pin_density::sizes(m, k);
    let size = |i: usize| (sz[i].0 as i64, sz[i].1 as i64);
    let ws: i128 = m
        .rows
        .segments
        .iter()
        .map(|s| i128::from(i64::from(s.x_hi) - i64::from(s.x_lo)) * i128::from(m.rows.height))
        .sum();
    let movable: Vec<usize> = (0..m.objs.len()).filter(|&i| m.objs.movable[i]).collect();
    let area_m: i128 = movable
        .iter()
        .map(|&i| {
            let (w, h) = size(i);
            i128::from(w * h)
        })
        .sum();
    let area_macro: i128 = movable
        .iter()
        .filter(|&&i| m.objs.multi_row[i])
        .map(|&i| {
            let (w, h) = size(i);
            i128::from(w * h)
        })
        .sum();
    let (ws_f, am_f) = (ws as f64, area_m as f64);
    let cap = k.target_density * ws_f;
    if am_f > cap {
        return Err(Diagnostic::new(
            OVER_CAPACITY,
            format!(
                "movable area {am_f} is over the capacity {cap}: target density {} times whitespace {ws_f} (square DBU)",
                k.target_density
            ),
        ));
    }
    // The standard cells, by area; all movable objects when there is no standard cell.
    let mut cells: Vec<usize> = movable
        .iter()
        .copied()
        .filter(|&i| !m.objs.multi_row[i])
        .collect();
    if cells.is_empty() {
        cells.clone_from(&movable);
    }
    cells.sort_unstable_by_key(|&i| {
        let (w, h) = size(i);
        (w * h, i)
    });
    let n = cells.len();
    // `floor` of the product in f64; the cap keeps at least one cell.
    let trim = ((k.filler_trim * n as f64).floor() as usize).min(n.saturating_sub(1) / 2);
    let kept = &cells[trim..n - trim];
    let (mut sw, mut sh) = (0_i128, 0_i128);
    for &i in kept {
        let (w, h) = size(i);
        sw += i128::from(w);
        sh += i128::from(h);
    }
    let (w, h) = if kept.is_empty() {
        (0.0, 0.0)
    } else {
        (sw as f64 / kept.len() as f64, sh as f64 / kept.len() as f64)
    };
    // Eq. 13 with the charge of a macro scaled by rho_t, so the total charge is rho_t A_ws.
    let fill_area = cap - (am_f - (1.0 - k.target_density) * area_macro as f64);
    let one = w * h;
    let wanted = if one > 0.0 && fill_area > 0.0 {
        (fill_area / one).round()
    } else {
        0.0
    };
    let bound = FILLERS_PER_OBJECT.saturating_mul(m.objs.len());
    if wanted > bound as f64 {
        return Err(Diagnostic::new(
            TOO_MANY_FILLERS,
            format!(
                "{wanted} fillers of {w} by {h} are needed to fill the whitespace {ws_f} (square DBU) to the target density {}; the bound is {bound} ({FILLERS_PER_OBJECT} per object)",
                k.target_density
            ),
        ));
    }
    let count = wanted as usize;
    Ok(FillerPlan {
        w,
        h,
        count,
        movable_area: am_f,
        whitespace: ws_f,
    })
}

/// Sets the lower-left corner of every filler of `st` to a uniform random point of `region`
/// that keeps the filler inside it (a filler larger than the region sits at its corner). The
/// objects keep their positions.
pub fn scatter(plan: &FillerPlan, region: &Rect, st: &mut GpState, rng: &mut Rng) {
    let (x0, y0) = (f64::from(region.lo.x), f64::from(region.lo.y));
    let sx = (region.width() as f64 - plan.w).max(0.0);
    let sy = (region.height() as f64 - plan.h).max(0.0);
    for f in st.fillers.clone() {
        st.x[f] = x0 + rng.next_f64() * sx;
        st.y[f] = y0 + rng.next_f64() * sy;
    }
}
