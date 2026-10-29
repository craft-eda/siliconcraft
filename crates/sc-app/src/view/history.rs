//! Paged metadata for the current step's journal.

use sc_core::id::Epoch;
use sc_db::HistoryState;

/// Metadata for one committed transaction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryEntry<'a> {
    /// Commit label.
    pub label: &'a str,
    /// Epoch published by the commit.
    pub epoch: Epoch,
    /// Whether this group is currently applied.
    pub applied: bool,
}

/// One page of history metadata.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryPage<'a> {
    /// Entries in commit order.
    pub entries: Vec<HistoryEntry<'a>>,
    /// Offset of the next page, if any.
    pub next: Option<usize>,
}

/// Returns a bounded page without exposing historical snapshots.
#[must_use]
pub fn page(state: HistoryState<'_>, offset: usize, limit: usize) -> HistoryPage<'_> {
    let start = offset.min(state.groups.len());
    let end = start.saturating_add(limit).min(state.groups.len());
    let entries = state.groups[start..end]
        .iter()
        .enumerate()
        .map(|(index, group)| HistoryEntry {
            label: &group.label,
            epoch: group.epoch,
            applied: start + index < state.applied,
        })
        .collect();
    HistoryPage {
        entries,
        next: (end < state.groups.len() && limit != 0).then_some(end),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sc_db::Db;

    #[test]
    fn pages_include_redo_metadata_and_commit_epochs() {
        let mut db = Db::new();
        let mut t = db.begin();
        t.add_module("a");
        let first = t.commit("first").epoch;
        let mut t = db.begin();
        t.add_module("b");
        let second = t.commit("second").epoch;
        db.undo().unwrap();
        let a = page(db.history_state(), 0, 1);
        assert_eq!(
            a.entries,
            vec![HistoryEntry {
                label: "first",
                epoch: first,
                applied: true
            }]
        );
        assert_eq!(a.next, Some(1));
        let b = page(db.history_state(), a.next.unwrap(), 1);
        assert_eq!(
            b.entries,
            vec![HistoryEntry {
                label: "second",
                epoch: second,
                applied: false
            }]
        );
        assert_eq!(b.next, None);
    }
}
