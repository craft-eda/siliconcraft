//! The design-rule stage: `opt.buffer`.
//!
//! `buffer.rs` is the command, `source.rs` reads a flat net from the timer and the hierarchy
//! index into the input of the tree builder of `sc-opt`, and `drc_view.rs` is the design-rule
//! check of a design on a trial placement with the one estimator and timer of the command, and
//! `trial_def.rs` writes the trial placement the command ends on as DEF (`def_out`).

use crate::registry::Registry;

mod buffer;

#[doc(hidden)]
pub use buffer::run_timer_per_round;
mod drc_view;
mod repair;
mod source;
mod trial_def;

/// Adds the commands of the stage to `reg`.
pub(crate) fn add_all(reg: &mut Registry) {
    buffer::add(reg);
}
