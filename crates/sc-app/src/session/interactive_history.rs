//! Bounded accepted replay owners and exact journal evidence.

use super::super::{codes, flow::Step};
use craft_api::diag::Diagnostic;
use craft_api::fact::FactSet;
use craft_api::knob::KnobValue;
use craft_db::checkpoint::CheckpointHash;
use craft_db::{Db, DbSourceIdentity};
use serde::{Deserialize, Serialize};

/// Transient decoded replay description. Accepted records retain only encoded backing.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReplayEnvelope {
    pub step: Step,
    pub execution: ReplayExecution,
}

/// Exact ordered settings and external replay prerequisites for one accepted command.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReplayExecution {
    #[serde(with = "replay_settings")]
    pub set: Vec<(String, KnobValue)>,
    pub hermetic: bool,
    pub python: bool,
    pub build: RecordedBuild,
    pub identity: crate::config::Identity,
}

/// Constructor build identity, independent of worker executable and manifest paths.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordedBuild {
    pub text: String,
    pub known: bool,
}

pub(super) fn normalized_settings(
    set: &[(String, KnobValue)],
) -> Result<Vec<(String, KnobValue)>, Diagnostic> {
    set.iter()
        .map(|(name, value)| {
            let value = if let KnobValue::Float(value) = value {
                craft_cmd_base::knob_value(name, &toml::Value::Float(*value))?;
                KnobValue::Float(if *value == 0.0 { 0.0 } else { *value })
            } else {
                value.clone()
            };
            Ok((name.clone(), value))
        })
        .collect()
}

mod replay_settings {
    use super::{KnobValue, normalized_settings};
    use serde::{Deserialize, Serialize};
    pub(super) fn serialize<S: serde::Serializer>(
        set: &[(String, KnobValue)],
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        normalized_settings(set)
            .map_err(|error| serde::ser::Error::custom(error.message))?
            .serialize(serializer)
    }
    pub(super) fn deserialize<'de, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Vec<(String, KnobValue)>, D::Error> {
        let set = Vec::<(String, KnobValue)>::deserialize(deserializer)?;
        normalized_settings(&set).map_err(|error| serde::de::Error::custom(error.message))
    }
}

/// Existing terminal session command limit, selected explicitly by normal callers.
pub const DEFAULT_MAX_ACCEPTED_COMMANDS: usize = 200;

/// The explicit bound of the accepted commands a Session keeps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SessionHistoryPolicy {
    pub max_accepted_commands: usize,
}
impl SessionHistoryPolicy {
    /// Checks a positive, representable command bound.
    /// # Errors
    /// `APP1103` for zero or an overflowing bound.
    pub fn new(max_accepted_commands: usize) -> Result<Self, Diagnostic> {
        if max_accepted_commands == 0
            || max_accepted_commands
                .checked_mul(std::mem::size_of::<AcceptedRecord>())
                .is_none_or(|bytes| bytes > isize::MAX as usize)
        {
            return Err(Diagnostic::new(
                codes::HISTORY_POLICY,
                "history requires a positive representable command limit",
            ));
        }
        Ok(Self {
            max_accepted_commands,
        })
    }

    /// The selected values, for the caller's startup diagnostics.
    #[must_use]
    pub fn startup_note(self) -> Diagnostic {
        Diagnostic::new(
            codes::HISTORY_POLICY_NOTE,
            format!(
                "interactive history: {} accepted commands",
                self.max_accepted_commands
            ),
        )
    }
}

/// An exact stored input.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredOrigin {
    pub path: Box<str>,
    pub hash: CheckpointHash,
}

/// A fixed reason why this command has no certified whole-command undo span.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UndoBarrier {
    SourceChanged,
    IncompleteEpochs,
}

/// Evidence only. A later undo consumer must revalidate after pruning.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UndoEvidence {
    NoGroups,
    DenseEpochSpan { entry: u64, exit: u64 },
    Barrier(UndoBarrier),
}

/// A fixed reason why whole-command actions cannot cross an accepted record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionBarrier {
    SourceChanged,
    IncompleteEpochs,
    NonUndoableMutation,
    PythonHook,
    QueryChangedState,
}

/// Classification fixed from registered contracts and actual accepted evidence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionClass {
    TransparentQuery,
    UndoableMutation,
    Barrier(ActionBarrier),
}

/// Original commit identities immediately adjacent to the applied boundary.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct JournalFrontier {
    before: Option<u64>,
    after: Option<u64>,
}
impl JournalFrontier {
    pub(super) fn capture(db: &Db) -> Self {
        let state = db.history_state();
        Self {
            before: state
                .applied
                .checked_sub(1)
                .and_then(|n| state.groups.get(n))
                .map(|g| g.epoch.0),
            after: state.groups.get(state.applied).map(|g| g.epoch.0),
        }
    }
}

/// Current accepted replay lineage disposition. Action transitions have a separate owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReplayDisposition {
    Applied,
    Undone,
    Abandoned,
}

/// An accepted command. No decoded Step or parameter AST is retained.
#[derive(Debug)]
pub struct AcceptedRecord {
    pub sequence: u64,
    pub parent: Option<u64>,
    pub disposition: ReplayDisposition,
    pub before_facts: FactSet,
    pub after_facts: FactSet,
    pub before_hash: CheckpointHash,
    pub after_hash: CheckpointHash,
    pub before_origin: Option<StoredOrigin>,
    pub after_origin: StoredOrigin,
    pub before_design: u64,
    pub before_generation: u32,
    pub after_design: u64,
    pub generation: u32,
    pub undo: UndoEvidence,
    pub action: ActionClass,
    pub(super) redo_next: Option<u64>,
    pub(super) redo_segment_tip: Option<u64>,
    pub(super) encoded: Box<[u8]>,
}
impl AcceptedRecord {
    #[must_use]
    pub fn encoded_replay(&self) -> &[u8] {
        &self.encoded
    }
}

/// One fixed-capacity record vector. Re-enabling never resets it.
#[derive(Debug)]
pub struct SessionHistory {
    pub(crate) policy: SessionHistoryPolicy,
    pub(crate) records: Vec<AcceptedRecord>,
    pub(super) active_tip: Option<u64>,
    pub(super) redo_head: Option<u64>,
    pub(super) revision: u64,
    pub(super) frontier: JournalFrontier,
    pub(super) design: u64,
    pub(super) generation: u32,
}
impl SessionHistory {
    pub(crate) fn new(policy: SessionHistoryPolicy) -> Result<Self, Diagnostic> {
        let mut records = Vec::new();
        records
            .try_reserve_exact(policy.max_accepted_commands)
            .map_err(|_| {
                Diagnostic::new(
                    codes::HISTORY_RESERVATION,
                    "cannot reserve accepted record metadata",
                )
            })?;
        Ok(Self {
            policy,
            records,
            active_tip: None,
            redo_head: None,
            revision: 0,
            frontier: JournalFrontier::default(),
            design: 0,
            generation: 0,
        })
    }
    #[must_use]
    pub fn records(&self) -> &[AcceptedRecord] {
        &self.records
    }
    /// Active replay records in immutable creation order, without copying envelopes.
    pub fn active_records(&self) -> impl Iterator<Item = &AcceptedRecord> {
        self.records
            .iter()
            .filter(|record| record.disposition == ReplayDisposition::Applied)
    }
    pub(super) fn record(&self, sequence: u64) -> Option<&AcceptedRecord> {
        usize::try_from(sequence.checked_sub(1)?)
            .ok()
            .and_then(|n| self.records.get(n))
    }
}

pub(crate) fn encode(envelope: &ReplayEnvelope) -> Option<Box<[u8]>> {
    let value = craft_api::json::sorted(&serde_json::to_value(envelope).ok()?);
    serde_json::to_vec(&value).ok().map(Vec::into_boxed_slice)
}

pub(crate) fn evidence(
    db: &Db,
    source: &DbSourceIdentity,
    generation: u32,
    entry: u64,
) -> UndoEvidence {
    let (after_generation, _, issued) = db.command_revision();
    if !source.same_db(&db.source_identity()) || generation != after_generation {
        return UndoEvidence::Barrier(UndoBarrier::SourceChanged);
    }
    if issued.0 == entry {
        return UndoEvidence::NoGroups;
    }
    certify_groups(db.history(), entry, issued.0)
}

fn certify_groups(groups: &[craft_db::journal::Group], entry: u64, exit: u64) -> UndoEvidence {
    let mut expected = entry.checked_add(1);
    for group in groups.iter().filter(|group| group.epoch.0 > entry) {
        if expected != Some(group.epoch.0) {
            return UndoEvidence::Barrier(UndoBarrier::IncompleteEpochs);
        }
        expected = group.epoch.0.checked_add(1);
    }
    if exit.checked_add(1) == expected {
        UndoEvidence::DenseEpochSpan { entry, exit }
    } else {
        UndoEvidence::Barrier(UndoBarrier::IncompleteEpochs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dense_evidence_rejects_internal_undo_and_partial_pruning() {
        let mut db = Db::new();
        let source = db.source_identity();
        for name in ["a", "b", "c"] {
            let mut t = db.begin();
            t.add_module(name);
            let _ = t.commit(name);
        }
        assert_eq!(
            evidence(&db, &source, 0, 0),
            UndoEvidence::DenseEpochSpan { entry: 0, exit: 3 }
        );
        let mut groups = db.history().to_vec();
        groups[1].epoch = craft_core::id::Epoch(1);
        assert_eq!(groups.len(), 3);
        assert_eq!(
            certify_groups(&groups, 0, 3),
            UndoEvidence::Barrier(UndoBarrier::IncompleteEpochs)
        );
        db.set_undo_limit(2);
        assert_eq!(
            evidence(&db, &source, 0, 0),
            UndoEvidence::Barrier(UndoBarrier::IncompleteEpochs)
        );
        db.undo().unwrap();
        assert_eq!(
            evidence(&db, &source, 0, 1),
            UndoEvidence::Barrier(UndoBarrier::IncompleteEpochs)
        );
    }
}
