//! The pin density area adjustment.
//!
//! A cell with many pins per area is hard to route around, so `OpenROAD` `gpl` (`placerBase.cpp`,
//! the construction of the instances; no publication describes it, the source is the reading)
//! gives every movable cell with more than two signal pins the area its pins ask for at the
//! mean pin density of the movable cells:
//!
//! - `d = (signal pins of the movable cells) / (area of the movable cells)`;
//! - a movable cell with `p > 2` signal pins has the linear scale
//!   `s = sqrt((p / d) / area)`, clamped to `[SCALE_MIN, SCALE_MAX]` (0.95 and 1.2);
//! - the box grows about its centre to `2 floor(floor(w s) / 2)` by `2 floor(floor(h s) / 2)`
//!   (whole database units, as `gpl` truncates).
//!
//! The signal pins are those of the master that are not power or ground, connected or not. The
//! grown size enters the density model (charge, overflow, the area of the penalty) and the
//! fillers; the wire model keeps the pins where the true cell puts them and legalisation sees
//! the true size. A movable macro (an object taller than a row) is not adjusted: the mixed-size
//! flow places macros by their own rules. When the grown movable area is over the capacity
//! (`target_density` times the whitespace), where `gpl` stops with an error, the adjustment is
//! left out with the note `PLC0415`.

#![allow(
    clippy::cast_precision_loss,
    clippy::many_single_char_names,
    reason = "areas to f64; sizes are whole database units; the letters of the rule"
)]

use craft_api::diag::Diagnostic;
use craft_kernel::{for_chunks_mut, tree_reduce};

use crate::codes::{PIN_DENSITY_ADJUST, PIN_DENSITY_SKIPPED};
use crate::knobs::GlobalKnobs;
use crate::model::PlaceModel;

/// The objects of a task.
const GRAIN: usize = 1024;

/// The least linear scale of the adjustment (`gpl`).
pub const SCALE_MIN: f64 = 0.95;

/// The greatest linear scale of the adjustment (`gpl`).
pub const SCALE_MAX: f64 = 1.2;

/// What [`adjust`] did.
#[derive(Clone, Debug, PartialEq)]
pub struct Adjust {
    /// The size of every object in its snapshot orientation as the density model sees it.
    pub sizes: Vec<(f64, f64)>,
    /// The cells that grew or shrank.
    pub cells: usize,
    /// The area added (negative for a net shrink), in square database units.
    pub added: f64,
    /// The area of the movable objects at their true sizes.
    pub movable: f64,
    /// `(area with the adjustment, capacity)` when the adjustment was left out because the grown
    /// movable area is over `target_density` times the whitespace.
    pub skipped: Option<(f64, f64)>,
}

/// The size of every object in its snapshot orientation as the density model sees it: the true
/// size, grown by the adjustment when the run is one of the routability passes
/// ([`GlobalKnobs::pin_density`]). A fixed object keeps its true size (the density model gives
/// it no charge).
#[must_use]
pub fn sizes(m: &PlaceModel, knobs: &GlobalKnobs) -> Vec<(f64, f64)> {
    adjust(m, knobs).sizes
}

/// The adjustment of `m` and what it did. When the grown movable area would be over the
/// capacity the sizes stay true and `skipped` says so.
#[must_use]
pub fn adjust(m: &PlaceModel, knobs: &GlobalKnobs) -> Adjust {
    let n = m.objs.len();
    let mut out = vec![(0.0, 0.0); n];
    for_chunks_mut(&mut out, GRAIN, |start, chunk| {
        for (k, o) in chunk.iter_mut().enumerate() {
            let i = start + k;
            let (w, h) = m.objs.size(i, m.objs.orient[i]);
            *o = (f64::from(w), f64::from(h));
        }
    });
    let idx_all: Vec<usize> = (0..n).filter(|&i| m.objs.movable[i]).collect();
    let movable: f64 = tree_reduce(
        &idx_all,
        GRAIN,
        |c| c.iter().map(|&i| out[i].0 * out[i].1).sum::<f64>(),
        |a, b| a + b,
    )
    .unwrap_or(0.0);
    let none = |sizes: Vec<(f64, f64)>, skipped| Adjust {
        sizes,
        cells: 0,
        added: 0.0,
        movable,
        skipped,
    };
    if !knobs.pin_density() {
        return none(out, None);
    }
    let movable_cell = |i: usize| m.objs.movable[i] && !m.objs.multi_row[i];
    let idx: Vec<usize> = (0..n).filter(|&i| movable_cell(i)).collect();
    let (pins, area) = tree_reduce(
        &idx,
        GRAIN,
        |c| {
            c.iter().fold((0.0_f64, 0.0_f64), |a, &i| {
                (
                    a.0 + f64::from(m.objs.signal_pins[i]),
                    a.1 + out[i].0 * out[i].1,
                )
            })
        },
        |a, b| (a.0 + b.0, a.1 + b.1),
    )
    .unwrap_or((0.0, 0.0));
    if !(area > 0.0 && pins > 0.0) {
        return none(out, None);
    }
    let density = pins / area;
    let mut grown = out.clone();
    for_chunks_mut(&mut grown, GRAIN, |start, chunk| {
        for (k, o) in chunk.iter_mut().enumerate() {
            let i = start + k;
            let p = m.objs.signal_pins[i];
            if !movable_cell(i) || p <= 2 || o.0 * o.1 <= 0.0 {
                continue;
            }
            let s = libm::sqrt(f64::from(p) / density / (o.0 * o.1)).clamp(SCALE_MIN, SCALE_MAX);
            let side = |v: f64| 2.0 * libm::floor(libm::floor(v * s) / 2.0);
            *o = (side(o.0), side(o.1));
        }
    });
    let (cells, added) = tree_reduce(
        &idx,
        GRAIN,
        |c| {
            c.iter().fold((0_usize, 0.0_f64), |a, &i| {
                let d = grown[i].0 * grown[i].1 - out[i].0 * out[i].1;
                (a.0 + usize::from(grown[i] != out[i]), a.1 + d)
            })
        },
        |a, b| (a.0 + b.0, a.1 + b.1),
    )
    .unwrap_or((0, 0.0));
    let ws: f64 = m
        .rows
        .segments
        .iter()
        .map(|s| f64::from(s.x_hi - s.x_lo) * f64::from(m.rows.height))
        .sum();
    let cap = knobs.target_density * ws;
    if movable + added > cap {
        return none(out, Some((movable + added, cap)));
    }
    Adjust {
        sizes: grown,
        cells,
        added,
        movable,
        skipped: None,
    }
}

/// The note of a run that asked for the adjustment: `PLC0414` when it was applied, `PLC0415`
/// when it was left out.
#[must_use]
pub fn note(a: &Adjust) -> Diagnostic {
    match a.skipped {
        Some((area, cap)) => Diagnostic::new(
            PIN_DENSITY_SKIPPED,
            format!(
                "the movable area with the pin density adjustment, {area}, is over the capacity {cap} (square DBU); the cells keep their true sizes"
            ),
        ),
        None => Diagnostic::new(
            PIN_DENSITY_ADJUST,
            format!(
                "{} cells changed size, {:.2} percent of the movable area added",
                a.cells,
                if a.movable > 0.0 {
                    100.0 * a.added / a.movable
                } else {
                    0.0
                }
            ),
        ),
    }
}
