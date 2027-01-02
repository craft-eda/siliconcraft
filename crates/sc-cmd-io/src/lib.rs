//! The commands that read and write design files, one module per format.

pub mod codes;
pub mod def_file;
mod hierarchy;

mod bookshelf;
mod cell_models;
mod def;
mod gds;
mod lib_build;
mod library;
mod record;
mod saif;
mod sdc;
mod sdf;
mod spef;
mod stats;
mod upf;
mod verilog;
mod waveform;
mod word;
mod write_sdc;
mod write_spef;

pub use codes::CODES;
pub use gds::write_stream as write_gds_stream;
pub use spef::{SpefNets, WrittenNet, spef_nets, write_spef_nets};

/// Adds the commands and the knobs of every format to `reg`. `tool_version` is the text of the
/// build id, which `io.read_bookshelf` records in its synthetic library.
pub fn register(reg: &mut dyn craft_api::command::Registry<craft_kernel::Ctx>, tool_version: &str) {
    use craft_api::knob::Knobs as _;

    reg.add_knobs(sc_libbuild::LibFitKnobs::defs());
    reg.add_knobs(sc_libbuild::LibSyntheticKnobs::defs());
    reg.add_knobs(sc_timing::SdfKnobs::defs());
    bookshelf::add(reg, tool_version);
    cell_models::add(reg);
    def::add(reg);
    gds::add(reg);
    lib_build::add(reg, tool_version);
    library::add(reg);
    record::add(reg);
    saif::add(reg);
    sdc::add(reg);
    sdf::add(reg);
    spef::add(reg);
    stats::add(reg);
    upf::add(reg);
    verilog::add(reg);
    waveform::add(reg);
    word::add(reg);
    write_sdc::add(reg);
    write_spef::add(reg);
    hierarchy::add(reg);
}
