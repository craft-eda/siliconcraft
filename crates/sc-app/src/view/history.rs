//! Paged metadata for the current step's journal.

use sc_core::id::Epoch;
use sc_db::HistoryState;
use sc_view::{
    error::{ErrorKind, ViewError},
    limits::Limits,
};

/// An epoch and UTF-8 byte range in a preallocated publication buffer.
#[derive(Clone, Copy, Debug)]
pub(super) struct FrozenHistoryEntry {
    pub epoch: Epoch,
    pub start: usize,
    pub end: usize,
}

/// A borrowed complete current-step history. No journal group or snapshot escapes.
#[derive(Clone, Copy, Debug)]
pub struct FrozenHistoryRef<'a> {
    entries: &'a [FrozenHistoryEntry],
    labels: &'a [u8],
    applied: usize,
}
impl<'a> FrozenHistoryRef<'a> {
    pub(super) fn new(entries: &'a [FrozenHistoryEntry], labels: &'a [u8], applied: usize) -> Self {
        Self {
            entries,
            labels,
            applied,
        }
    }
    #[must_use]
    pub fn len(self) -> usize {
        self.entries.len()
    }
    #[must_use]
    pub fn is_empty(self) -> bool {
        self.entries.is_empty()
    }
    #[must_use]
    pub fn applied(self) -> usize {
        self.applied
    }
    #[must_use]
    pub fn entry(self, index: usize) -> Option<HistoryEntry<'a>> {
        let entry = self.entries.get(index)?;
        Some(HistoryEntry {
            label: std::str::from_utf8(self.labels.get(entry.start..entry.end)?).ok()?,
            epoch: entry.epoch,
            applied: index < self.applied,
        })
    }
}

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
///
/// # Errors
/// Returns `InvalidParams` when the limit is zero or exceeds policy or protocol bounds.
pub fn page<'a>(
    state: HistoryState<'a>,
    offset: usize,
    limit: usize,
    limits: &Limits,
) -> Result<HistoryPage<'a>, ViewError> {
    if limit == 0 {
        return Err(ViewError::new(
            ErrorKind::InvalidParams,
            "limit must be positive",
        ));
    }
    if u64::try_from(limit).unwrap_or(u64::MAX) > limits.page_server_max.min(1024) {
        return Err(ViewError::new(
            ErrorKind::InvalidParams,
            "limit exceeds the configured or protocol limit",
        ));
    }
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
    Ok(HistoryPage {
        entries,
        next: (end < state.groups.len()).then_some(end),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use sc_db::Db;

    #[test]
    fn invalid_history_page_limits_are_rejected() {
        let db = Db::new();
        let limits = Limits {
            page_server_max: 3,
            ..Limits::default()
        };
        let zero = page(db.history_state(), 0, 0, &limits).unwrap_err();
        assert_eq!(zero.kind, ErrorKind::InvalidParams);
        assert_eq!(zero.message, "limit must be positive");
        for limit in [4, usize::MAX] {
            let error = page(db.history_state(), 0, limit, &limits).unwrap_err();
            assert_eq!(error.kind, ErrorKind::InvalidParams);
            assert_eq!(
                error.message,
                "limit exceeds the configured or protocol limit"
            );
        }
        assert!(page(db.history_state(), 0, 3, &limits).is_ok());
    }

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
        let a = page(db.history_state(), 0, 1, &Limits::default()).unwrap();
        assert_eq!(
            a.entries,
            vec![HistoryEntry {
                label: "first",
                epoch: first,
                applied: true
            }]
        );
        assert_eq!(a.next, Some(1));
        let b = page(db.history_state(), a.next.unwrap(), 1, &Limits::default()).unwrap();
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
