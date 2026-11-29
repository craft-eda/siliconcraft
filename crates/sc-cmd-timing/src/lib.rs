//! The design-rule stage: `opt.buffer`, `opt.repair_design` and `opt.remove_buffers`.
//!
//! `buffer.rs` holds the two buffering commands (one code: a trial placement for `opt.buffer`,
//! the committed placement for `opt.repair_design`), `source.rs` reads a flat net from the timer
//! and the hierarchy index into the input of the tree builder of `sc-opt`, `drc_view.rs` is the
//! design-rule check of a design with the one estimator and timer of the command, `repair.rs`
//! the repair rounds, `buffer_rows.rs` the rows of the buffering, `remove.rs` the removal of
//! inserted buffer trees (and `opt.remove_buffers`) and `recover.rs` the recovery of
//! `opt.repair_design`, and `trial_def.rs` writes the trial placement the command ends on as
//! DEF (`def_out`).

mod buffer;
mod buffer_rows;

pub(crate) use buffer::undo_commits;
pub(crate) use buffer::{BufferCmd, BufferOut, BufferParams, LogicalTreesCmd, LogicalTreesParams};

#[doc(hidden)]
pub use buffer::{repair_design_timer_per_round, run_timer_per_round};
mod drc_view;
mod place_changed;
pub mod predict;
pub mod regions;
pub mod size_input;
#[doc(hidden)]
pub use place_changed::{ChangedPlaced, place_changed_cells};
pub(crate) use place_changed::{place_cells, stats};
pub(crate) use sc_opt::pass_placer::Moved;
mod rebuffer;
#[doc(hidden)]
pub use rebuffer::run_failing_after_level;
mod recover;
pub mod reference;
mod remap_timing;
pub(crate) use remap_timing::run_rounds as remap_rounds;
pub(crate) use remap_timing::{RemapTimingCmd, RemapTimingOut, RemapTimingParams};
mod remove;
mod remove_guard;
mod repair;
mod source;
mod timing_repair;
mod timing_stage;
mod timing_swap;
mod trial_def;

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

/// Adds the commands of the stage to `reg`.
pub(crate) fn add_all(reg: &mut dyn sc_api::command::Registry<sc_kernel::Ctx>) {
    buffer::add(reg);
    remove::add(reg);
    rebuffer::add(reg);
    timing_repair::add(reg);
    remap_timing::add(reg);
}
