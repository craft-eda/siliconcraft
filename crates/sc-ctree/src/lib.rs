//! The clock tree record (extension `ctree`) and the work on it that every clock tree stage
//! shares: adoption of a tree in the netlist, the transaction hook that keeps the record up to
//! date, removal, the report and the user data.
//!
//! Readers (tree builders, refinement, optimisation, the timer's wire model, routing, the
//! GUI) use [`ClockTreeRecord`] and [`Tree`] only: lookups by pin, port and net are binary
//! searches, the nodes of a tree are columns in breadth-first order. See the design page
//! `design/cts/tree-building`.
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

pub mod adopt;
pub mod codes;
mod hook;
mod lead;
pub mod netlist;
pub mod record;
pub mod remove;
pub mod report;
mod trace;
pub mod user;

use std::sync::Arc;

pub use adopt::{
    Adopted, ClockSource, adopt, adopt_stopping_at, adopt_to_rebuild, check_flat, kept_buffers,
    kept_inverters,
};
pub use codes::CODES;
pub use record::{
    BalancePoint, CTREE, ClockTreeRecord, DropReason, NodeData, NodeRef, Obj, Role, SkewGroup,
    Stage, State, Tree, TreeMeta, UserData,
};

use craft_api::diag::Diagnostic;
use craft_db::{Design, Txn};

/// The instances the live clock trees of `design` are made of: the repeaters and gates, sorted.
/// A register sink is not one: a repair may give it a larger cell, so it may have to move. Empty
/// without a live record.
#[must_use]
pub fn tree_cells(design: &Design) -> Vec<craft_core::id::InstId> {
    let Some(rec) = ClockTreeRecord::of(design).filter(|r| r.is_live()) else {
        return Vec::new();
    };
    let mut out: Vec<craft_core::id::InstId> = rec
        .trees()
        .iter()
        .flat_map(|t| {
            (0..t.len())
                .filter(|&i| t.role(i).is_repeater() || t.role(i) == Role::Gate)
                .map(move |i| t.obj(i))
        })
        .filter_map(|o| match o {
            Obj::Pin(p) => Some(*design.pins.inst.get(p.raw())),
            Obj::Port(_) | Obj::Point => None,
        })
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

/// Drops the trees of the record of `txn`'s design, if it has live ones, because placement
/// command `command` moves the sinks. Returns the note `CTR0102`, or `None` when there was
/// nothing to drop.
///
/// # Errors
/// A database error of setting the extension.
pub fn drop_for_placement(
    txn: &mut Txn<'_>,
    command: &str,
) -> Result<Option<Diagnostic>, craft_db::DbError> {
    let Some(rec) = ClockTreeRecord::of(txn.design()).filter(|r| r.is_live()) else {
        return Ok(None);
    };
    let r = rec.without_trees(State::Dropped(
        DropReason::Placement,
        format!("the clock tree record was dropped: {command} moves the sinks of the clock trees"),
    ));
    let note = r.drop_note();
    txn.set_extension(Arc::new(r))?;
    Ok(note)
}

/// The note of a record that went from live to dropped between `before` and `after`, for the
/// runner of a step to report.
#[must_use]
pub fn newly_dropped(before: &Design, after: &Design) -> Option<Diagnostic> {
    let was_live = ClockTreeRecord::of(before).is_some_and(ClockTreeRecord::is_live);
    let now = ClockTreeRecord::of(after)?;
    if was_live { now.drop_note() } else { None }
}
