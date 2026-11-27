//! The commands that read and write design files, one module per format.

use crate::BuildId;

mod bookshelf;
mod cell_models;
mod def;
mod gds;
mod lib;
mod record;
mod saif;
mod sdc;
mod sdf;
mod spef;
mod upf;
mod verilog;
mod waveform;
mod write_sdc;
mod write_spef;

pub(crate) use def::write_def_file;
pub use gds::write_stream as write_gds_stream;
pub(crate) use spef::spef_net;

/// The note for an activity annotation that a read replaces: a design holds one, whatever its
/// source.
pub(crate) fn replaced_note(
    d: &sc_db::Design,
    kind: sc_power::annotation::SourceKind,
    file: &str,
) -> Option<sc_api::diag::Diagnostic> {
    let old = d.ext::<sc_power::Annotation>(&sc_power::ACTIVITY)?;
    Some(sc_api::diag::Diagnostic::new(
        sc_power::codes::ANNOTATION_REPLACED,
        format!(
            "the activity of {} (a {} read at the scope `{}`) is replaced by the activity of {} \
             (a {} read); a design holds one activity annotation",
            old.file(),
            old.kind().label(),
            old.scope(),
            file,
            kind.label()
        ),
    ))
}

/// Adds the commands of every format to `reg`.
pub(crate) fn add_all(reg: &mut dyn sc_api::command::Registry<sc_kernel::Ctx>, build: &BuildId) {
    bookshelf::add(reg, build);
    cell_models::add(reg);
    def::add(reg);
    gds::add(reg);
    lib::add(reg);
    record::add(reg);
    saif::add(reg);
    sdc::add(reg);
    sdf::add(reg);
    spef::add(reg);
    upf::add(reg);
    verilog::add(reg);
    waveform::add(reg);
    write_sdc::add(reg);
    write_spef::add(reg);
}
