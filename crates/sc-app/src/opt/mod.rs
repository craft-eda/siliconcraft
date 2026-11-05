//! The design-rule stage: `opt.buffer`.
//!
//! `buffer.rs` is the command, `source.rs` reads a flat net from the timer and the hierarchy
//! index into the input of the tree builder of `sc-opt`, and `drc_view.rs` is the design-rule
//! check of a design on a trial placement.

use crate::registry::Registry;

mod buffer;
mod drc_view;
mod repair;
mod source;

/// Adds the commands of the stage to `reg`.
pub(crate) fn add_all(reg: &mut Registry) {
    buffer::add(reg);
}
