//! The read side of a session for a levelised pass ([`BitBody::pass_view`]): the rows, the
//! region tags and the table of the gates, split so that tasks read the rows while they change
//! the table.
//!
//! A pass that hashes the gates of a `Counts` session in waves (the strash of `craft-logic`) reads
//! the operands and tags of earlier waves and offers keys to the striped table at once. The
//! table is a field of the session, so a method that gives the table out as `&mut` would block
//! every read through `&self`; this one gives out both borrows at the same time, field by field.
//! The view owns nothing: no allocation, no copy.

use super::*;
use crate::hash::Striped;

/// Read-only access to the rows and region tags of a session, as [`BitBody::view`],
/// [`BitBody::fanin_lits`] and [`BitBody::tag`] give them.
#[derive(Copy, Clone)]
pub struct PassView<'a> {
    ops: &'a [[u32; 2]],
    tags: &'a Tags,
    ties: &'a [(u32, bool)],
}

impl PassView<'_> {
    /// The number of local ids.
    #[must_use]
    pub fn id_bound(&self) -> u32 {
        self.ops.len() as u32
    }

    /// What local node `l` is (see [`BitBody::view`]).
    #[inline]
    #[must_use]
    pub fn view(&self, l: u32) -> View {
        view_of(self.ops, self.ties, l)
    }

    /// The operands of a gate as local literals, the lower first (see [`BitBody::fanin_lits`]).
    #[inline]
    #[must_use]
    pub fn fanin_lits(&self, l: u32) -> Option<[u32; 2]> {
        fanin_lits_of(self.ops, l)
    }

    /// The region tag of a node (0 for none).
    #[inline]
    #[must_use]
    pub fn tag(&self, l: u32) -> u32 {
        self.tags.get(l)
    }
}

impl<B: BorrowMut<BitIr>> BitBody<B, Counts> {
    /// The rows of the session for reading and its table of the gates for offers from several
    /// tasks (see the module doc). The table is the one `open_counts` reserved: empty at open,
    /// for the pass to fill.
    pub fn pass_view(&mut self) -> (PassView<'_>, Striped<'_>) {
        (
            PassView {
                ops: &self.ops,
                tags: &self.tags,
                ties: &self.ties,
            },
            self.table.striped(),
        )
    }
}
