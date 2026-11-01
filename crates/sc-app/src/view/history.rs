//! Paged metadata for the current step's journal.

use sc_core::id::Epoch;
use sc_db::HistoryState;
use sc_view::{
    error::{ErrorKind, ViewError},
    limits::Limits,
};

use super::{ViewCatalog, metadata::FrozenMetadataRef, properties::ViewOutput, selection};
use sc_kernel::Job;
use sc_view::{
    Validate,
    request::{Cursor, HistoryQuery},
    response::QueryResult,
};

fn invalid_cursor() -> ViewError {
    ViewError::new(
        ErrorKind::InvalidParams,
        "history cursor does not match query, lease or row boundary",
    )
}
fn exhausted() -> ViewError {
    ViewError::new(
        ErrorKind::ResourceExhausted,
        "history output layout unavailable",
    )
}
fn hex(out: &mut [u8], mut value: u64, job: &Job) -> Result<(), ViewError> {
    for byte in out.iter_mut().rev() {
        selection::charge(job)?;
        *byte = b"0123456789abcdef"[(value & 15) as usize];
        value >>= 4;
    }
    Ok(())
}
fn binding(q: &HistoryQuery, job: &Job) -> Result<[u8; 113], ViewError> {
    let mut out = [b'0'; 113];
    out[0] = b'j';
    for (i, byte) in q.key.session.0.into_iter().enumerate() {
        hex(&mut out[1 + i * 2..3 + i * 2], u64::from(byte), job)?;
    }
    hex(&mut out[33..49], q.key.design, job)?;
    hex(&mut out[49..57], u64::from(q.key.generation), job)?;
    hex(&mut out[57..73], q.key.epoch, job)?;
    hex(&mut out[73..89], q.key.revision, job)?;
    hex(&mut out[89..105], q.lease.0, job)?;
    hex(&mut out[105..113], u64::from(q.limit), job)?;
    Ok(out)
}
fn start(
    q: &HistoryQuery,
    binding: &[u8; 113],
    total: usize,
    job: &Job,
) -> Result<usize, ViewError> {
    let Some(cursor) = &q.cursor else {
        return Ok(0);
    };
    let bytes = cursor.0.as_bytes();
    if bytes.len() != 129 {
        return Err(invalid_cursor());
    }
    for (a, b) in bytes[..113].iter().zip(binding) {
        selection::charge(job)?;
        if a != b {
            return Err(invalid_cursor());
        }
    }
    let mut ordinal = 0u64;
    for byte in &bytes[113..] {
        selection::charge(job)?;
        let digit = match byte {
            b'0'..=b'9' => byte - b'0',
            b'a'..=b'f' => byte - b'a' + 10,
            _ => return Err(invalid_cursor()),
        };
        ordinal = (ordinal << 4) | u64::from(digit);
    }
    let ordinal = usize::try_from(ordinal).map_err(|_| invalid_cursor())?;
    if ordinal == 0 || ordinal >= total || ordinal % q.limit as usize != 0 {
        return Err(invalid_cursor());
    }
    Ok(ordinal)
}

/// Project one bounded page from the exact leased journal, holding allocation credit.
///
/// # Errors
/// Refuses invalid leases/cursors, uncaptured metadata, exhausted work and byte credit.
pub fn query(
    catalog: &ViewCatalog,
    request: &HistoryQuery,
    limits: &Limits,
    job: &Job,
) -> Result<ViewOutput<QueryResult<Vec<sc_view::response::HistoryEntry>>>, ViewError> {
    let view = catalog.get(request.lease, request.key)?;
    request.validate(limits)?;
    selection::charge(job)?;
    let FrozenMetadataRef::Captured { history, .. } = view.metadata() else {
        return Err(ViewError::new(
            ErrorKind::Unavailable,
            "history metadata was not captured",
        ));
    };
    let binding = binding(request, job)?;
    let start = start(request, &binding, history.len(), job)?;
    let end = start
        .saturating_add(request.limit as usize)
        .min(history.len());
    let more = end < history.len();
    if more && limits.string_bytes < 129 {
        return Err(ViewError::new(
            ErrorKind::ResourceExhausted,
            "history cursor exceeds string limit",
        ));
    }
    let mut bytes = std::mem::size_of::<QueryResult<Vec<sc_view::response::HistoryEntry>>>()
        .checked_add(
            sc_db::accounting::fresh_vec_layout::<sc_view::response::HistoryEntry>(end - start)
                .map_err(|_| exhausted())?
                .size(),
        )
        .and_then(|n| n.checked_add(if more { 129 } else { 0 }))
        .ok_or_else(exhausted)?;
    // Only the bounded requested range is visited before admitting its backing.
    for index in start..end {
        selection::charge(job)?;
        let row = history.entry(index).ok_or_else(exhausted)?;
        if row.label.len() as u64 > limits.string_bytes {
            return Err(ViewError::new(
                ErrorKind::ResourceExhausted,
                "history label exceeds string limit",
            ));
        }
        for _ in row.label.chars() {
            selection::charge(job)?;
        }
        bytes = bytes.checked_add(row.label.len()).ok_or_else(exhausted)?;
    }
    let credit = catalog.budget().reserve(bytes)?;
    let mut data = selection::vector(end - start)?;
    for index in start..end {
        selection::charge(job)?;
        let row = history.entry(index).ok_or_else(exhausted)?;
        data.push(sc_view::response::HistoryEntry {
            label: selection::owned(row.label, job)?,
            epoch: row.epoch.0,
            applied: row.applied,
        });
    }
    let next = if more {
        let mut token = [b'0'; 129];
        token[..113].copy_from_slice(&binding);
        hex(&mut token[113..], end as u64, job)?;
        Some(Cursor(selection::owned(
            std::str::from_utf8(&token).map_err(|_| exhausted())?,
            job,
        )?))
    } else {
        None
    };
    Ok(ViewOutput {
        data: QueryResult {
            key: request.key,
            data,
            truncated: more,
            next,
        },
        _credit: credit,
    })
}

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
