//! The commands that read and write design files, one module per format.

pub mod codes;
mod hierarchy;

mod bookshelf;
mod cell_models;
mod def;
mod gds;
mod library;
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

pub use codes::CODES;
pub use gds::write_stream as write_gds_stream;
pub(crate) use spef::spef_net;

/// The note for an activity annotation that a read replaces: a design holds one, whatever its
/// source.
#[must_use]
pub fn replaced_note(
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

pub(crate) fn blake3_text(bytes: [u8; 32]) -> String {
    format!("blake3:{}", blake3::Hash::from_bytes(bytes).to_hex())
}

/// Adds the commands and the knobs of every format to `reg`. `tool_version` is the text of the
/// build id, which `io.read_bookshelf` records in its synthetic library.
pub fn register(reg: &mut dyn sc_api::command::Registry<sc_kernel::Ctx>, tool_version: &str) {
    use sc_api::knob::Knobs as _;

    reg.add_knobs(sc_libbuild::LibSyntheticKnobs::defs());
    reg.add_knobs(sc_timing::SdfKnobs::defs());
    bookshelf::add(reg, tool_version);
    cell_models::add(reg);
    def::add(reg);
    gds::add(reg);
    library::add(reg);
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
    hierarchy::add(reg);
}
