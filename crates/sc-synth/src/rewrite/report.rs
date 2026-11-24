//! What a round did.

use sc_api::diag::Diagnostic;
use sc_core::id::{InstId, ModuleId, NetId};

/// What a scoped round did.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ScopeReport {
    /// The regions covered: spliced or left as they are because the cover is their cells.
    pub regions: u32,
    /// The gates the regions replaced.
    pub replaced: u32,
    /// The gates the splices made.
    pub created: u32,
    /// The outputs of the region covers relaxed to their delay-optimal arrival.
    pub relaxed: u32,
    /// The regions whose cover equals their cells: not spliced.
    pub unchanged: u32,
    /// The regions left as they are because their cover drives an output from a constant or
    /// reads one (a leaf net that is only a constant of the timer is an ordinary input).
    pub constant_left: u32,
    /// Of those, the regions whose cover drives an output from a constant or reads one.
    pub constant_cover: u32,
    /// The regions the round grew from the critical gates.
    pub found: u32,
    /// The regions that could not be read (`SYN0432`, `SYN0433`).
    pub unreadable: u32,
    /// The regions left as they are because their cover needs a buffer and the libraries have
    /// none.
    pub no_buffer: u32,
    /// Cells with two outputs in the regions before the splices.
    pub multi_before: u32,
    /// Cells with two outputs the splices made.
    pub multi_after: u32,
    /// The worst gate slack before the round, in ps.
    pub worst_slack_before_ps: Option<f64>,
    /// The notes of the planning, in region order.
    pub notes: Vec<Diagnostic>,
    /// The instances the splices made, with their module.
    pub created_ids: Vec<(ModuleId, InstId)>,
    /// The instances the splices deleted, with their module.
    pub deleted_ids: Vec<(ModuleId, InstId)>,
    /// The regions whose cover was spliced.
    pub spliced: u32,
    /// The regions left as they are because their cover is larger than their cells (a
    /// rewrite that only shrinks).
    pub skipped_larger: u32,
    /// The leaf nets of the regions covered, ascending.
    pub leaf_nets: Vec<NetId>,
    /// The instances of the regions left as they are because their cover is their cells,
    /// ascending.
    pub unchanged_ids: Vec<InstId>,
    /// The regions a generator rebuilt from another subject, by the name of the candidate.
    pub chosen: std::collections::BTreeMap<String, u32>,
    /// The regions a generator left as they are, by reason.
    pub left: std::collections::BTreeMap<String, u32>,
}

impl ScopeReport {
    /// The two-output cells the splices took out net of those they made.
    #[must_use]
    pub fn multi_output_replaced(&self) -> u32 {
        self.multi_before.saturating_sub(self.multi_after)
    }
}

/// Why a round made no change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoopWhy {
    /// No gate is in the scope (of this many gates).
    NoGate(usize),
    /// No region could be read and kept (none was grown, or each is unreadable, needs a missing
    /// buffer or has a cover that reads a constant).
    NoRegion,
    /// Every region has the cells its cover gives.
    Unchanged,
}

/// The outcome of [`super::rewrite_round`]: the transaction to commit, or nothing to do.
#[allow(clippy::large_enum_variant, reason = "one value per round")]
pub enum Planned {
    /// Nothing to remap: why, and what was looked at.
    Noop(NoopWhy, ScopeReport),
    /// The splices are in the transaction; the report says what they did.
    Spliced(ScopeReport),
}
