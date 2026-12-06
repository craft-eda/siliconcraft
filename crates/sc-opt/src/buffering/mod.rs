//! The buffering of a design: trees for the high-fanout nets, the repair of the design rules, the
//! removal of inserted buffer trees and the recovery after the repair. The commands the stage `buffer`,
//! `opt.repair_design` and the pass `logical_trees` (`sc-cmd-timing`) and the passes `buffer_trees`
//! and `remove_buffers` (`passes.rs`) run the same body.
//!
//! `buffer.rs` is the body (one function for the trial placement of the stage `buffer`, the committed
//! placement of `opt.repair_design` and `buffer_trees`, and no placement of
//! the pass `logical_trees`), `source.rs` reads a flat net from the timer and the hierarchy index into
//! the input of the tree builder, `drc_view.rs` is the design-rule check of a design with the one
//! estimator and timer of the run, `repair.rs` the repair rounds, `buffer_rows.rs` the rows of the
//! buffering, `remove.rs` the removal of inserted buffer trees, `recover.rs` the recovery of
//! `opt.repair_design`, `place_changed.rs` the placement of the changed cells and `trial_def.rs`
//! writes the trial placement a run ends on as DEF (`def_out`). The body takes the database and
//! the environment (`sc_kernel::Cx`), so a pass and a command both call it.

#![allow(
    clippy::missing_errors_doc,
    reason = "the body of the commands and passes: the errors are the codes of their metadata"
)]

pub mod buffer;
pub mod buffer_rows;
pub mod drc_view;
pub mod passes;
pub mod place_changed;
pub mod rebuffer;
pub mod recover;
pub mod remove;
pub mod repair;
pub mod source;
pub mod trial_def;

pub use buffer::{
    BufferOut, Extra, Select, Skipped, repair_design_timer_per_round, run_timer_per_round,
    run_with, undo_commits,
};
pub use drc_view::DrcCounts;
pub use passes::{BufferTrees, BufferTrial, LogicalTrees, Rebuffer, RemoveBuffers};
pub use place_changed::{ChangedPlaced, place_cells, place_changed_cells, stats};
pub use recover::RecoveryOut;
pub use remove::{RemovalOut, ScopeParam, run_removal};
pub use repair::RepairOut;

/// The independent check of an edit (`crate::verify`) before it commits: a self-check of our own
/// work, so it runs only with `run.self_check` on. With the knob off it reads nothing and the
/// edit commits as it is; a run that succeeds gives the same output either way.
///
/// # Errors
/// `OPT0004` for an edit the check refuses; `API0003` for a bad `run.self_check`.
#[doc(hidden)]
pub fn verify_edit(
    env: &sc_kernel::Env,
    hier: &crate::Hier<'_>,
    txn: &sc_db::Txn<'_>,
) -> Result<(), sc_api::diag::Diagnostic> {
    if !sc_synth::self_check_on(&env.knobs)? {
        return Ok(());
    }
    crate::verify(hier, txn).map(drop)
}

/// [`verify_edit`] for the removal of buffers whose nets stay (`apply_cells`):
/// `crate::remove::verify_cells`, whose counts these callers do not use.
///
/// # Errors
/// `OPT0040` or `OPT0094` for a removal the check refuses; `API0003` for a bad `run.self_check`.
#[doc(hidden)]
pub fn verify_cells_edit(
    env: &sc_kernel::Env,
    hier: &crate::Hier<'_>,
    txn: &sc_db::Txn<'_>,
    scope: crate::remove::Scope<'_>,
) -> Result<(), sc_api::diag::Diagnostic> {
    if !sc_synth::self_check_on(&env.knobs)? {
        return Ok(());
    }
    crate::remove::verify_cells(hier, txn, scope).map(drop)
}

/// [`verify_edit`] for the removal of the buffers of one origin (`remove::apply`, nets deleted):
/// `crate::remove::verify_of`, whose counts the caller does not use.
///
/// # Errors
/// `OPT0040` or `OPT0094` for a removal the check refuses; `API0003` for a bad `run.self_check`.
#[doc(hidden)]
pub fn verify_of_edit(
    env: &sc_kernel::Env,
    hier: &crate::Hier<'_>,
    txn: &sc_db::Txn<'_>,
    scope: crate::remove::Scope<'_>,
    origin: sc_db::InstOrigin,
) -> Result<(), sc_api::diag::Diagnostic> {
    if !sc_synth::self_check_on(&env.knobs)? {
        return Ok(());
    }
    crate::remove::verify_of(hier, txn, scope, origin).map(drop)
}
