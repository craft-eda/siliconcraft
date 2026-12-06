//! The commands of the optimisation stage: `optimize`, `opt.repair_design`, `opt.rebuffer` and
//! `opt.repair_timing` (the hold mode), and the bodies of the stages `remap`, `logical_trees` and
//! `buffer` of `synthesize`.
//!
//! `buffer.rs` holds `opt.repair_design` and the shells of the stages `buffer` and
//! `logical_trees` (parameters and metadata; the body is `sc_opt::buffering`: the passes
//! `buffer_trial` and `logical_trees`, the committed placement for `opt.repair_design`),
//! `optimize.rs` the order of the passes of a flow stage, `rebuffer.rs` `opt.rebuffer`, `timing_repair.rs` `opt.repair_timing` and `remap_timing.rs` the shell of the
//! pass `remap_timing`. [`register`] adds the commands and the knobs of the crate to a registry.

mod buffer;
mod optimize;
pub mod predict;
mod rebuffer;
pub mod reference;
pub mod regions;
mod remap_timing;
pub mod size_input;
mod timing_repair;
mod trial_def;

/// The stage estimates of `opt.repair_timing` for the agreement tests of the crate.
#[cfg(feature = "testing")]
#[doc(hidden)]
pub mod testing;

pub use buffer::{
    BufferCmd, BufferParams, LogicalTreesCmd, LogicalTreesParams, run_buffer_trial,
    run_logical_trees,
};
pub use remap_timing::{RemapTimingCmd, RemapTimingParams, run_pass_on as run_remap_timing};
pub use sc_opt::buffering::BufferOut;
pub use sc_opt::buffering::{
    ChangedPlaced, RecoveryOut, place_cells, place_changed_cells, stats, undo_commits,
    verify_cells_edit, verify_edit, verify_of_edit,
};
pub use trial_def::write_trial_def;

#[doc(hidden)]
/// The command body of the hidden reference entry points of the benchmark harness
/// (`xtask-stack`): the buffering with the options of [`Extra`].
#[doc(hidden)]
pub use sc_opt::buffering::{Extra, Select, run_with};
#[doc(hidden)]
pub use sc_opt::buffering::{repair_design_timer_per_round, run_timer_per_round};

/// What the harness readers (`predict`, `reference`, `regions`, `size_input`) need of the
/// application: `load` gives a context of its own for a checkpoint file, a scratch folder and
/// knob settings (`NAME=VALUE`), with every knob at its default and the settings applied, and
/// `parse_set` reads one setting. `sc-app` has both (`sc_app::harness_host`), because it holds
/// the section registry and the knob registry.
pub struct Host<'a> {
    /// Loads a checkpoint into a context of its own.
    pub load: &'a LoadFn,
    /// Reads one `NAME=VALUE` setting.
    pub parse_set: &'a ParseFn,
}

/// The checkpoint loader of a [`Host`]: file, scratch folder, settings.
pub type LoadFn = dyn Fn(
    &std::path::Path,
    &std::path::Path,
    &[String],
) -> Result<sc_kernel::Ctx, sc_api::diag::Diagnostic>;

/// The reader of one setting of a [`Host`].
pub type ParseFn =
    dyn Fn(&str) -> Result<(String, sc_api::knob::KnobValue), sc_api::diag::Diagnostic>;

/// Adds the commands and the knobs of the crate to `reg`.
pub fn register(reg: &mut dyn sc_api::command::Registry<sc_kernel::Ctx>) {
    use sc_api::knob::Knobs as _;

    reg.add_knobs(sc_opt::OptKnobs::defs());
    reg.add_knobs(sc_opt::OptBufferKnobs::defs());
    reg.add_knobs(sc_opt::OptRepairDesignKnobs::defs());
    reg.add_knobs(sc_opt::OptRepairTimingKnobs::defs());
    reg.add_knobs(sc_opt::OptRemapTimingKnobs::defs());
    reg.add_knobs(sc_opt::OptRebufferKnobs::defs());
    buffer::add(reg);
    rebuffer::add(reg);
    timing_repair::add(reg);
    optimize::add(reg);
}
