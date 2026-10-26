//! The commands that read and write design files, one module per format.

use crate::registry::Registry;

mod lib;
mod sdc;
mod verilog;

/// Adds the commands of every format to `reg`.
pub(crate) fn add_all(reg: &mut Registry) {
    lib::add(reg);
    sdc::add(reg);
    verilog::add(reg);
}
