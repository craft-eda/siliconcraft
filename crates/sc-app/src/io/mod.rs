//! The commands that read and write design files, one module per format.

use crate::BuildId;
use crate::registry::Registry;

mod bookshelf;
mod lib;
mod sdc;
mod verilog;

/// Adds the commands of every format to `reg`.
pub(crate) fn add_all(reg: &mut Registry, build: &BuildId) {
    bookshelf::add(reg, build);
    lib::add(reg);
    sdc::add(reg);
    verilog::add(reg);
}
