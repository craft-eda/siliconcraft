//! The synthesis commands: `read`, `elaborate`, `synthesize` and its stage commands `synth.lower`,
//! `synth.remove_unread`, `synth.logic_opt`, `synth.clock_gating`, `synth.datapath`, `synth.map`,
//! `synth.check` and `synth.insert_ties`, `design.uniquify` and the design for test commands
//! (`dft.*`, `io.write_stil`). [`register`] adds them and their knobs to a registry.

pub mod adder_truth;
mod check;
mod clock_gate;
pub mod codes;
mod datapath;
mod dft;
pub mod elaborate;
mod golden_side;
mod logic_opt;
mod lower;
mod lower_inline;
mod map;
mod marks;
mod remove_unread;
mod rtl;
mod scan_probe;
pub(crate) mod scoped;
mod synthesize;
pub mod tie;
mod uniquify;

pub use codes::CODES;

/// Adds the commands and the knobs of the crate to `reg`: the synthesis commands, `design.uniquify`
/// and the design for test commands (`dft.*`). The knob sets that `sc-cmd-timing` reads too
/// (`SynthKnobs`, `MapKnobs`, `CheckKnobs`, `SatKnobs`) stay in the list of `sc-app`.
pub fn register(reg: &mut dyn sc_api::command::Registry<sc_kernel::Ctx>) {
    use sc_api::knob::Knobs as _;

    reg.add_knobs(sc_word::WordKnobs::defs());
    reg.add_knobs(sc_frontend::FrontendKnobs::defs());
    reg.add_knobs(sc_frontend::SlangKnobs::defs());
    reg.add_knobs(sc_synth::DatapathKnobs::defs());
    reg.add_knobs(sc_synth::LogicOptKnobs::defs());
    reg.add_knobs(sc_synth::ClockGateKnobs::defs());
    reg.add_knobs(sc_synth::WordPassKnobs::defs());
    rtl::add(reg);
    elaborate::add(reg);
    check::add(reg);
    lower::add(reg);
    remove_unread::add(reg);
    logic_opt::add(reg);
    clock_gate::add(reg);
    datapath::add(reg);
    map::add(reg);
    tie::add(reg);
    synthesize::add(reg);
    uniquify::add(reg);
    dft::add_all(reg);
}
