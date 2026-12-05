//! The commands of the optimisation stage: `opt.buffer`, `opt.buffer_trees`, `opt.logical_trees`,
//! `opt.repair_design`, `opt.remove_buffers`, `opt.rebuffer`, `opt.repair_timing` (the hold
//! mode) and `optimize`, and the body of the stage `remap` of `synthesize`.
//!
//! `buffer.rs` holds the buffering commands (one body: a trial placement for `opt.buffer`, the
//! committed placement for `opt.repair_design`), `source.rs` reads a flat net from the timer
//! and the hierarchy index into the input of the tree builder of `sc-opt`, `drc_view.rs` is the
//! design-rule check of a design with the one estimator and timer of the command, `repair.rs`
//! the repair rounds, `buffer_rows.rs` the rows of the buffering, `remove.rs` the removal of
//! inserted buffer trees (and `opt.remove_buffers`) and `recover.rs` the recovery of
//! `opt.repair_design`, and `trial_def.rs` writes the trial placement the command ends on as
//! DEF (`def_out`). [`register`] adds the commands and the knobs of the crate to a registry.

mod buffer;
mod buffer_rows;
mod drc_view;
mod optimize;
mod place_changed;
pub mod predict;
mod rebuffer;
mod recover;
pub mod reference;
pub mod regions;
mod remap_timing;
mod remove;
mod repair;
pub mod size_input;
mod source;
mod timing_repair;
mod trial_def;

/// The stage estimates of `opt.repair_timing` for the agreement tests of the crate.
#[cfg(feature = "testing")]
#[doc(hidden)]
pub mod testing;

/// The independent check of an edit (`sc_opt::verify`) before it commits: a self-check of our own
/// work, so it runs only with `run.self_check` on. With the knob off it reads nothing and the
/// edit commits as it is; a run that succeeds gives the same output either way.
///
/// # Errors
/// `OPT0004` for an edit the check refuses; `API0003` for a bad `run.self_check`.
#[doc(hidden)]
pub fn verify_edit(
    env: &sc_kernel::Env,
    hier: &sc_opt::Hier<'_>,
    txn: &sc_db::Txn<'_>,
) -> Result<(), sc_api::diag::Diagnostic> {
    if !sc_synth::self_check_on(&env.knobs)? {
        return Ok(());
    }
    sc_opt::verify(hier, txn).map(drop)
}

/// [`verify_edit`] for the removal of buffers whose nets stay (`apply_cells`):
/// `sc_opt::remove::verify_cells`, whose counts these callers do not use.
///
/// # Errors
/// `OPT0040` or `OPT0094` for a removal the check refuses; `API0003` for a bad `run.self_check`.
#[doc(hidden)]
pub fn verify_cells_edit(
    env: &sc_kernel::Env,
    hier: &sc_opt::Hier<'_>,
    txn: &sc_db::Txn<'_>,
    scope: sc_opt::remove::Scope<'_>,
) -> Result<(), sc_api::diag::Diagnostic> {
    if !sc_synth::self_check_on(&env.knobs)? {
        return Ok(());
    }
    sc_opt::remove::verify_cells(hier, txn, scope).map(drop)
}

/// [`verify_edit`] for the removal of the buffers of one origin (`remove::apply`, nets deleted):
/// `sc_opt::remove::verify_of`, whose counts the caller does not use.
///
/// # Errors
/// `OPT0040` or `OPT0094` for a removal the check refuses; `API0003` for a bad `run.self_check`.
#[doc(hidden)]
pub fn verify_of_edit(
    env: &sc_kernel::Env,
    hier: &sc_opt::Hier<'_>,
    txn: &sc_db::Txn<'_>,
    scope: sc_opt::remove::Scope<'_>,
    origin: sc_db::InstOrigin,
) -> Result<(), sc_api::diag::Diagnostic> {
    if !sc_synth::self_check_on(&env.knobs)? {
        return Ok(());
    }
    sc_opt::remove::verify_of(hier, txn, scope, origin).map(drop)
}

pub use buffer::undo_commits;
pub use buffer::{BufferCmd, BufferOut, BufferParams, LogicalTreesCmd, LogicalTreesParams};
pub use place_changed::{ChangedPlaced, place_cells, place_changed_cells, stats};
pub use remap_timing::{RemapTimingCmd, RemapTimingParams, run_pass_on as run_remap_timing};
// Public for the test of `sc-app` that runs it on a session (`tests/it/opt_trial_def.rs`).
#[doc(hidden)]
pub use trial_def::write_trial_def;

/// The command body of the hidden reference entry points of the benchmark harness
/// (`xtask-stack`): the buffering with the options of [`Extra`].
#[doc(hidden)]
pub use buffer::{Extra, Select, run_with};
#[doc(hidden)]
pub use buffer::{repair_design_timer_per_round, run_timer_per_round};
#[doc(hidden)]
pub use rebuffer::run_failing_after_level;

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
    remove::add(reg);
    rebuffer::add(reg);
    timing_repair::add(reg);
    optimize::add(reg);
}
