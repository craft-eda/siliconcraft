//! The commands that read and write design files, one module per format.

use crate::BuildId;
use crate::registry::Registry;

mod bookshelf;
mod def;
mod lib;
mod sdc;
mod verilog;

pub(crate) use def::write_def_file;

/// Adds the commands of every format to `reg`.
pub(crate) fn add_all(reg: &mut Registry, build: &BuildId) {
    bookshelf::add(reg, build);
    def::add(reg);
    lib::add(reg);
    sdc::add(reg);
    verilog::add(reg);
}
