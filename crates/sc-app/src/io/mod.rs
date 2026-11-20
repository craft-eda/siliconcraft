//! The commands that read and write design files, one module per format.

use crate::BuildId;
use crate::registry::Registry;

mod bookshelf;
mod cell_models;
mod def;
mod gds;
mod lib;
mod saif;
mod sdc;
mod spef;
mod verilog;
mod write_spef;

pub(crate) use def::write_def_file;
pub use gds::write_stream as write_gds_stream;
pub(crate) use spef::spef_net;

/// Adds the commands of every format to `reg`.
pub(crate) fn add_all(reg: &mut Registry, build: &BuildId) {
    bookshelf::add(reg, build);
    cell_models::add(reg);
    def::add(reg);
    gds::add(reg);
    lib::add(reg);
    saif::add(reg);
    sdc::add(reg);
    spef::add(reg);
    verilog::add(reg);
    write_spef::add(reg);
}
