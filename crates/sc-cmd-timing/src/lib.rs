//! The commands of the optimisation stage: `optimize`, and the bodies of the stages `remap`,
//! `logical_trees` and `buffer` of `synthesize`.
//!
//! `buffer.rs` holds the shells of the stages `buffer` and `logical_trees` (parameters and
//! metadata; the body is `sc_opt::buffering`: the passes `buffer_trial` and `logical_trees`),
//! `optimize.rs` the order of the passes of a flow stage,
//! `timing_repair.rs` the report of the phase `setup` and `remap_timing.rs` the shell of the
//! pass `remap_timing`. [`register`] adds the commands and the knobs of the crate to a registry.

mod buffer;
mod optimize;
mod optimize_point;
pub mod regions;
mod remap_timing;
pub mod size_input;
mod timing_repair;
mod trial_def;

/// The stage estimates of the setup search for the agreement tests of the crate.
#[cfg(feature = "testing")]
#[doc(hidden)]
pub mod testing;

pub use buffer::{
    BufferCmd, BufferParams, LogicalTreesCmd, LogicalTreesParams, run_buffer_trial,
    run_logical_trees,
};
pub use optimize::{OPTIONAL_PHASES as OPTIMIZE_PHASES, phase_passes, run_setup_final};
pub use remap_timing::{RemapTimingCmd, RemapTimingParams, run_pass_on as run_remap_timing};
pub use sc_opt::buffering::BufferOut;
pub use sc_opt::buffering::{
    ChangedPlaced, place_cells, place_changed_cells, stats, undo_commits, verify_cells_edit,
    verify_edit, verify_of_edit,
};
pub use trial_def::write_trial_def;

#[doc(hidden)]
pub use sc_opt::buffering::run_timer_per_round;

/// What the harness readers (`regions`, `size_input`) need of the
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
) -> Result<craft_kernel::Ctx, craft_api::diag::Diagnostic>;

/// The reader of one setting of a [`Host`].
pub type ParseFn =
    dyn Fn(&str) -> Result<(String, craft_api::knob::KnobValue), craft_api::diag::Diagnostic>;

/// Adds the commands and the knobs of the crate to `reg`.
pub fn register(reg: &mut dyn craft_api::command::Registry<craft_kernel::Ctx>) {
    use craft_api::knob::Knobs as _;

    reg.add_knobs(sc_opt::OptKnobs::defs());
    reg.add_knobs(sc_opt::OptBufferKnobs::defs());
    reg.add_knobs(sc_opt::OptRepairDesignKnobs::defs());
    reg.add_knobs(sc_opt::OptRepairTimingKnobs::defs());
    reg.add_knobs(sc_opt::OptRemapTimingKnobs::defs());
    reg.add_knobs(sc_opt::OptRebufferKnobs::defs());
    reg.add_knobs(sc_opt::OptRestructureKnobs::defs());
    reg.add_knobs(sc_opt::OptRecoveryKnobs::defs());
    reg.add_knobs(sc_opt::OptSizingKnobs::defs());

    optimize::add(reg);
}
