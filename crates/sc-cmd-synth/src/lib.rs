//! The synthesis commands: `read`, `elaborate`, `synthesize` and its stage commands the stage `lower`,
//! The stage `dce`, the stage `logic_opt`, the stage `clock_gating`, the stage `datapath`, the stage `map`,
//! `synth.check` and the stage `ties`, the `uniquify` stage of `synthesize` and the design for test commands
//! (`dft.*`, `io.write_stil`). [`register`] adds them and their knobs to a registry.

mod astli;
mod check;
mod clock_gate;
mod clock_gate_report;
mod clock_roots;
pub mod codes;
mod datapath;
mod dft;
pub mod downto;
pub mod elaborate;
mod golden_side;
pub mod host;
mod logic_opt;
mod lower;
mod lower_inline;
mod map;
mod marks;
mod pipelines;
mod reader;
mod remove_unread;
mod rtl;
mod scan_probe;
pub(crate) mod scoped;
#[cfg(test)]
mod stage_contracts;
mod synthesize;
pub mod tie;
mod uniquify;
mod word_counts;

pub use codes::CODES;
pub use pipelines::PIPELINES;
pub use synthesize::window_meta;

/// The meta of a stage of `synthesize` that has a body, by the id of its row of the contract table
/// (the stage `lower`, the stage `dce`, the stage `logic_opt`, the stage `clock_gating`,
/// The stage `datapath`, the stage `map`, the stage `uniquify`, the stage `ties`). The stages are not
/// commands; their metas carry the contract rows, the phases and the summary metrics.
#[must_use]
pub fn stage_meta(id: &str) -> Option<craft_api::command::CommandMeta> {
    use craft_api::command::Command as _;
    Some(match id {
        "synth.lower" => lower::LowerCmd.meta(),
        "synth.remove_unread" => remove_unread::RemoveUnreadCmd.meta(),
        "synth.logic_opt" => logic_opt::LogicOptCmd.meta(),
        "synth.clock_gating" => clock_gate::ClockGateCmd.meta(),
        "synth.datapath" => datapath::DatapathCmd.meta(),
        "synth.map" => map::MapCmd.meta(),
        "design.uniquify" => uniquify::UniquifyCmd.meta(),
        "synth.insert_ties" => tie::InsertTiesCmd.meta(),
        _ => return None,
    })
}

/// Adds the commands and the knobs of the crate to `reg`: the synthesis commands, the `uniquify` stage of `synthesize`
/// and the design for test commands (`dft.*`). The knob sets that `sc-cmd-timing` reads too
/// (`SynthKnobs`, `MapKnobs`, `CheckKnobs`, `SatKnobs`) stay in the list of `sc-app`.
pub fn register(reg: &mut dyn craft_api::command::Registry<craft_kernel::Ctx>) {
    use craft_api::knob::Knobs as _;

    reg.add_knobs(craft_word::WordKnobs::defs());
    reg.add_knobs(craft_frontend::FrontendKnobs::defs());
    reg.add_knobs(craft_frontend::SlangKnobs::defs());
    reg.add_knobs(craft_frontend::VhdlKnobs::defs());
    reg.add_knobs(sc_synth::DatapathKnobs::defs());
    reg.add_knobs(sc_synth::LogicOptKnobs::defs());
    reg.add_knobs(sc_synth::ClockGateKnobs::defs());
    reg.add_knobs(sc_synth::WordPassKnobs::defs());
    reg.add_knobs(sc_synth::ExpandArrayGetKnobs::defs());
    reg.add_knobs(sc_synth::ExpandShiftxKnobs::defs());
    reg.add_knobs(sc_synth::CsaMergeKnobs::defs());
    reg.add_knobs(sc_synth::LegalizeBoothKnobs::defs());
    rtl::add(reg);
    elaborate::add(reg);
    check::add(reg);
    tie::add(reg);
    synthesize::add(reg);
    clock_gate_report::add(reg);
    dft::add_all(reg);
}
