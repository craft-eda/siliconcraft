//! Complete bounded metadata owned by one retained publication.

use sc_db::{HistoryState, accounting::fresh_vec_layout};
use sc_view::{
    error::{ErrorKind, ViewError},
    limits::Limits,
};

use super::history::{FrozenHistoryEntry, FrozenHistoryRef};
use super::timing_config::FrozenTimingConfig;

/// Supported complete-history publication bounds. These do not limit the engine journal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrozenMetadataPolicy {
    entries: usize,
    label_bytes: usize,
    total_bytes: usize,
    accounting_work: usize,
}
impl FrozenMetadataPolicy {
    /// Derive explicit bounds from resolved service policy.
    /// # Errors
    /// Rejects zero values, unsupported layouts and overflowing products.
    pub fn from_limits(limits: &Limits, accounting_work: usize) -> Result<Self, ViewError> {
        let invalid = || {
            ViewError::new(
                ErrorKind::InvalidParams,
                "frozen metadata limits overflow or are zero",
            )
        };
        let entries = usize::try_from(limits.page_server_max).map_err(|_| invalid())?;
        let label_bytes = usize::try_from(limits.string_bytes).map_err(|_| invalid())?;
        let total_bytes = entries.checked_mul(label_bytes).ok_or_else(invalid)?;
        if entries == 0 || label_bytes == 0 || accounting_work == 0 {
            return Err(invalid());
        }
        let policy = Self {
            entries,
            label_bytes,
            total_bytes,
            accounting_work,
        };
        policy.buffer_bytes().ok_or_else(|| {
            ViewError::new(ErrorKind::Unavailable, "frozen metadata layout unavailable")
        })?;
        Ok(policy)
    }
    #[must_use]
    pub fn entries(self) -> usize {
        self.entries
    }
    #[must_use]
    pub fn label_bytes(self) -> usize {
        self.label_bytes
    }
    #[must_use]
    pub fn total_bytes(self) -> usize {
        self.total_bytes
    }
    pub(crate) fn accounting_work(self) -> usize {
        self.accounting_work
    }
    pub(crate) fn buffer_bytes(self) -> Option<usize> {
        fresh_vec_layout::<FrozenHistoryEntry>(self.entries)
            .ok()?
            .size()
            .checked_add(fresh_vec_layout::<u8>(self.total_bytes).ok()?.size())
    }
}

/// Fixed producer refusal. No diagnostic or allocated error is emitted by publication.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MetadataRefusal {
    NotConfigured,
    Entries,
    LabelBytes,
    TotalBytes,
    UnsupportedLayout,
    Capacity,
}

/// Legacy low-level publications explicitly have no captured metadata.
#[derive(Clone, Copy, Debug)]
pub enum FrozenMetadataRef<'a> {
    NotCaptured,
    Captured {
        history: FrozenHistoryRef<'a>,
        configuration: Option<&'a FrozenTimingConfig>,
    },
}

#[derive(Debug)]
pub(super) struct FrozenMetadata {
    pub slot: usize,
    pub entries: Vec<FrozenHistoryEntry>,
    pub labels: Vec<u8>,
    pub applied: usize,
    pub configuration: Option<FrozenTimingConfig>,
}
impl FrozenMetadata {
    #[allow(
        clippy::large_types_passed_by_value,
        reason = "the frozen configuration is a fixed-size value, stored here without an allocation"
    )]
    pub fn new(
        slot: usize,
        policy: FrozenMetadataPolicy,
        configuration: Option<FrozenTimingConfig>,
    ) -> Result<Self, ViewError> {
        let mut entries = Vec::new();
        let mut labels = Vec::new();
        let exhausted = || {
            ViewError::new(
                ErrorKind::ResourceExhausted,
                "cannot allocate frozen metadata pool",
            )
        };
        entries
            .try_reserve_exact(policy.entries)
            .map_err(|_| exhausted())?;
        labels
            .try_reserve_exact(policy.total_bytes)
            .map_err(|_| exhausted())?;
        // The audited fresh-vector model requires exactly the reserved backing capacity.
        if entries.capacity() != policy.entries || labels.capacity() != policy.total_bytes {
            return Err(exhausted());
        }
        Ok(Self {
            slot,
            entries,
            labels,
            applied: 0,
            configuration,
        })
    }
    pub fn validate(
        &self,
        state: HistoryState<'_>,
        policy: FrozenMetadataPolicy,
    ) -> Result<(), MetadataRefusal> {
        if state.groups.len() > policy.entries {
            return Err(MetadataRefusal::Entries);
        }
        let mut bytes = 0usize;
        for group in state.groups {
            if group.label.len() > policy.label_bytes {
                return Err(MetadataRefusal::LabelBytes);
            }
            bytes = bytes
                .checked_add(group.label.len())
                .ok_or(MetadataRefusal::TotalBytes)?;
            if bytes > policy.total_bytes {
                return Err(MetadataRefusal::TotalBytes);
            }
        }
        if state.groups.len() > self.entries.capacity() || bytes > self.labels.capacity() {
            return Err(MetadataRefusal::Capacity);
        }
        Ok(())
    }
    /// Called only after validation and all credit claims, with an uninterrupted Db borrow.
    pub fn fill(&mut self, state: HistoryState<'_>) {
        self.clear();
        for group in state.groups {
            let start = self.labels.len();
            self.labels.extend_from_slice(group.label.as_bytes());
            self.entries.push(FrozenHistoryEntry {
                epoch: group.epoch,
                start,
                end: self.labels.len(),
            });
        }
        self.applied = state.applied;
    }
    pub fn clear(&mut self) {
        self.entries.clear();
        self.labels.clear();
        self.applied = 0;
    }
    pub fn borrowed(&self) -> FrozenMetadataRef<'_> {
        FrozenMetadataRef::Captured {
            history: FrozenHistoryRef::new(&self.entries, &self.labels, self.applied),
            configuration: self.configuration.as_ref(),
        }
    }
}
