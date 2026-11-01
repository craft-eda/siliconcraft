//! Whole-command actions over existing accepted records and journal/checkpoint owners.

use super::interactive::{AcceptedSeed, Baseline, recovery_path, unavailable};
use super::interactive_history::JournalFrontier;
use super::{
    ActionBarrier, ActionClass, InteractiveAdmissionError, InteractiveDisposition,
    InteractiveRecovery, InteractiveResult, ReplayDisposition, Session, SessionHistory,
    UndoBarrier, UndoEvidence,
};
use crate::view::PublicationKind;
use crate::{
    codes,
    flow::{Hook, Step},
    registry::Registry,
};
use sc_api::{command::CommandKind, diag::Diagnostic, fact::FactSet};
use sc_db::{Db, checkpoint::state_seed};
use sc_view::CommandStateKey;

pub(super) fn next_revision(history: &SessionHistory) -> Result<u64, Diagnostic> {
    history.revision.checked_add(1).ok_or_else(|| {
        Diagnostic::new(
            codes::ACTION_REVISION_EXHAUSTED,
            "logical command revision exhausted before effects",
        )
    })
}

pub(super) fn classify(
    reg: &Registry,
    step: &Step,
    evidence: UndoEvidence,
    marker_same: bool,
    facts_same: bool,
) -> ActionClass {
    use ActionBarrier as B;
    if let UndoEvidence::Barrier(reason) = evidence {
        return ActionClass::Barrier(match reason {
            UndoBarrier::SourceChanged => B::SourceChanged,
            UndoBarrier::IncompleteEpochs => B::IncompleteEpochs,
        });
    }
    if step
        .pre
        .iter()
        .chain(&step.post)
        .any(|hook| matches!(hook, Hook::Python { .. }))
    {
        return ActionClass::Barrier(B::PythonHook);
    }
    if crate::contract::is_query(reg, step) {
        return if marker_same && facts_same && evidence == UndoEvidence::NoGroups {
            ActionClass::TransparentQuery
        } else {
            ActionClass::Barrier(B::QueryChangedState)
        };
    }
    if crate::config::parts(step).iter().any(|p| {
        reg.command(p.command).is_none_or(|c| {
            let meta = c.meta();
            meta.kind == CommandKind::Mutation && !meta.undoable
        })
    }) {
        return ActionClass::Barrier(B::NonUndoableMutation);
    }
    ActionClass::UndoableMutation
}

fn uncertified(sequence: u64, reason: &str) -> Diagnostic {
    Diagnostic::new(
        codes::ACTION_UNCERTIFIED_SPAN,
        format!("command {sequence}: {reason}"),
    )
    .with_payload(serde_json::json!({"sequence": sequence, "reason": reason}))
}
fn barrier(sequence: u64, reason: ActionBarrier) -> Diagnostic {
    let (code, text) = match reason {
        ActionBarrier::SourceChanged => (
            codes::ACTION_UNCERTIFIED_SPAN,
            "source or generation changed",
        ),
        ActionBarrier::IncompleteEpochs => (
            codes::ACTION_UNCERTIFIED_SPAN,
            "incomplete original journal epochs",
        ),
        ActionBarrier::NonUndoableMutation => (
            codes::ACTION_NON_UNDOABLE,
            "mutation participant lacks undo certification",
        ),
        ActionBarrier::PythonHook => (
            codes::ACTION_NON_UNDOABLE,
            "Python hook lacks undo certification",
        ),
        ActionBarrier::QueryChangedState => (
            codes::ACTION_QUERY_CHANGED_STATE,
            "nominal query changed accepted state",
        ),
    };
    Diagnostic::new(code, format!("command {sequence}: {text}"))
        .with_payload(serde_json::json!({"sequence": sequence, "reason": text}))
}

/// Only scalar branch changes and one admitted exact seed path are staged.
pub(super) struct ActionPlan {
    redo: bool,
    target: u64,
    segment_tip: u64,
    base: Option<u64>,
    groups: usize,
    facts: FactSet,
    revision: u64,
    baseline_number: u64,
    baseline_next: u64,
    origin: Box<str>,
}

impl Session {
    /// Exact accepted logical authority. Geometry leases do not grant this authority.
    #[must_use]
    pub fn command_state_key(&self) -> Option<CommandStateKey> {
        Some(CommandStateKey {
            view: self.canonical_command_key()?,
            revision: self.interactive.as_ref()?.revision,
        })
    }

    /// Takes back the nearest certified whole mutation and its transparent query tail.
    /// # Errors
    /// Refuses stale authority, barriers, pruned spans and exhausted limits before effects.
    pub fn undo_interactive(
        &mut self,
        expected: CommandStateKey,
    ) -> Result<InteractiveResult, InteractiveAdmissionError> {
        self.action_interactive(expected, false)
    }
    /// Restores the saved original command segment without rerunning command or file effects.
    /// # Errors
    /// Refuses stale authority, invalid redo lineage, pruned spans and exhausted limits.
    pub fn redo_interactive(
        &mut self,
        expected: CommandStateKey,
    ) -> Result<InteractiveResult, InteractiveAdmissionError> {
        self.action_interactive(expected, true)
    }

    fn plan_action(
        &self,
        expected: CommandStateKey,
        redo: bool,
    ) -> Result<ActionPlan, InteractiveAdmissionError> {
        self.plan_action_with_epoch(expected, redo, self.ctx.db.command_revision().2.0)
    }

    pub(super) fn plan_action_with_epoch(
        &self,
        expected: CommandStateKey,
        redo: bool,
        issued: u64,
    ) -> Result<ActionPlan, InteractiveAdmissionError> {
        let current = self.command_state_key().ok_or_else(unavailable)?;
        if expected.view != current.view {
            return Err(InteractiveAdmissionError::StaleView);
        }
        if expected.revision != current.revision {
            return Err(InteractiveAdmissionError::StaleCommandState);
        }
        let history = self.interactive.as_ref().ok_or_else(unavailable)?;
        let revision = next_revision(history)?;
        validate_active(history)?;
        let record = select_target(history, redo)?;
        let target = record.sequence;
        if let ActionClass::Barrier(reason) = record.action {
            return Err(barrier(target, reason).into());
        }
        if record.action != ActionClass::UndoableMutation {
            return Err(uncertified(target, "target is not a mutation").into());
        }
        if history.design != current.view.design
            || history.generation != current.view.generation
            || record.after_design != current.view.design
            || record.generation != current.view.generation
        {
            return Err(uncertified(target, "source or generation changed").into());
        }
        if history.frontier != JournalFrontier::capture(&self.ctx.db) {
            return Err(uncertified(target, "accepted journal frontier changed").into());
        }
        let facts = self.accepted.as_ref().ok_or_else(unavailable)?.facts;
        if facts
            != if redo {
                record.before_facts
            } else {
                record.after_facts
            }
        {
            return Err(uncertified(target, "accepted facts differ from target boundary").into());
        }
        let segment_tip = if redo {
            record.redo_segment_tip
        } else {
            history.active_tip
        }
        .ok_or_else(|| uncertified(target, "missing original segment"))?;
        validate_segment(
            history,
            Some(segment_tip),
            record.parent,
            target,
            if redo {
                ReplayDisposition::Undone
            } else {
                ReplayDisposition::Applied
            },
        )?;
        if redo {
            validate_queries(history, history.active_tip, record.parent)?;
        }
        let groups = validate_groups(&self.ctx.db, record.undo, target, redo)?;
        epoch_headroom(issued, groups)?;
        let (baseline_number, baseline_next, origin) =
            self.admit_action_origin(history.policy.record_bytes)?;
        Ok(ActionPlan {
            redo,
            target,
            segment_tip,
            base: record.parent,
            groups,
            facts: if redo {
                record.after_facts
            } else {
                record.before_facts
            },
            revision,
            baseline_number,
            baseline_next,
            origin,
        })
    }

    fn admit_action_origin(
        &self,
        record_bytes: usize,
    ) -> Result<(u64, u64, Box<str>), InteractiveAdmissionError> {
        let baseline_number = self
            .recovery
            .next
            .checked_add(u64::from(
                self.recovery.pending && self.recovery.current.is_none(),
            ))
            .ok_or_else(|| {
                Diagnostic::new(
                    codes::RECOVERY_SEQUENCE,
                    "Session recovery baseline identity counter exhausted",
                )
            })?;
        let baseline_next = baseline_number.checked_add(1).ok_or_else(|| {
            Diagnostic::new(
                codes::RECOVERY_SEQUENCE,
                "Session recovery baseline identity counter exhausted",
            )
        })?;
        let origin: Box<str> = recovery_path(baseline_number)?.as_str().into();
        // The candidate and accepted seed overlap with the retained prior seed until save acceptance.
        let overlap = origin
            .len()
            .checked_mul(2)
            .and_then(|n| n.checked_add(std::mem::size_of::<Baseline>()))
            .and_then(|n| {
                n.checked_add(
                    self.accepted
                        .as_ref()
                        .and_then(|s| s.origin.as_ref())
                        .map_or(0, |o| o.path.len()),
                )
            });
        if overlap.is_none_or(|n| n > record_bytes) {
            return Err(InteractiveAdmissionError::RecordCapacity);
        }
        Ok((baseline_number, baseline_next, origin))
    }

    fn action_interactive(
        &mut self,
        expected: CommandStateKey,
        redo: bool,
    ) -> Result<InteractiveResult, InteractiveAdmissionError> {
        // Validate authority and candidate backing before cleanup, checkpoint capture or filesystem access.
        let _ = self.plan_action(expected, redo)?;
        self.ensure_recovery()?;
        // Recovery may consume a baseline identity. Revalidate the exact journal after cleanup.
        let plan = self.plan_action(expected, redo)?;
        let before = self.accepted.clone().ok_or_else(unavailable)?;
        let checkpoint = self.ctx.db.begin_command_checkpoint();
        let mut diagnostics = Vec::new();
        let body = sc_kernel::guard(|| {
            for _ in 0..plan.groups {
                if plan.redo {
                    self.ctx.db.redo()?;
                } else {
                    self.ctx.db.undo()?;
                }
            }
            let hash = state_seed(&self.ctx.db, plan.facts)?;
            assert!(
                self.recovery.cleanup.is_none() && self.recovery.candidate.is_none(),
                "action candidate creation follows complete retired-owner cleanup"
            );
            self.recovery.next = plan.baseline_next;
            self.recovery.candidate = Some(Baseline {
                number: plan.baseline_number,
                hash,
            });
            let path = recovery_path(plan.baseline_number)?;
            self.store
                .save_recovery_baseline(&path, hash, plan.facts, &self.ctx.db)?;
            Ok(hash)
        });
        let (disposition, recovery) = match body {
            Ok(hash) => {
                self.accepted = Some(AcceptedSeed {
                    facts: plan.facts,
                    hash,
                    origin: Some(super::StoredOrigin {
                        path: plan.origin,
                        hash,
                    }),
                });
                self.recovery.retire_current();
                assert!(
                    self.recovery.current.is_none() && self.recovery.candidate.is_some(),
                    "accepted action installs its candidate in a vacant current slot"
                );
                self.recovery.current = self.recovery.candidate.take();
                self.recovery.pending = false;
                self.recovery.pending_hash = None;
                if let Some(history) = &mut self.interactive {
                    install(history, plan.redo, plan.target, plan.segment_tip, plan.base);
                    history.revision = plan.revision;
                    history.frontier = JournalFrontier::capture(&self.ctx.db);
                }
                checkpoint.accept();
                if let Some(views) = &mut self.views {
                    views.publish(&self.ctx.db, PublicationKind::Accepted);
                }
                (
                    InteractiveDisposition::Accepted,
                    InteractiveRecovery::NotNeeded,
                )
            }
            Err(error) => {
                if let Some(candidate) = &self.recovery.candidate {
                    let owned = candidate
                        .path()
                        .is_ok_and(|path| self.store.owns_recovery_baseline(&path, candidate.hash));
                    if !owned {
                        self.recovery.candidate = None;
                    }
                }
                super::push_late(&mut diagnostics, error, "session_action");
                let recovery =
                    self.reject_interactive(checkpoint, before, &mut diagnostics, "session_action");
                (InteractiveDisposition::Rejected, recovery)
            }
        };
        let state = self.interactive_state();
        Ok(InteractiveResult {
            disposition,
            recovery,
            readiness: state.readiness,
            output: None,
            diagnostics: diagnostics.into_iter().map(|(_, _, d)| d).collect(),
            events: Vec::new(),
            metrics: Vec::new(),
            key: state.key,
            command_state: state.command_state,
            publication: state.publication,
            sink_error: None,
        })
    }
}

fn validate_active(history: &SessionHistory) -> Result<(), Diagnostic> {
    let mut cursor = history.active_tip;
    for count in 0..=history.records.len() {
        let Some(sequence) = cursor else {
            return if count == history.active_records().count() {
                Ok(())
            } else {
                Err(uncertified(
                    0,
                    "applied records differ from active parent chain",
                ))
            };
        };
        let record = history
            .record(sequence)
            .ok_or_else(|| uncertified(sequence, "missing active parent"))?;
        if record.disposition != ReplayDisposition::Applied
            || record.parent.is_some_and(|parent| parent >= sequence)
        {
            return Err(uncertified(sequence, "invalid active parent shape"));
        }
        cursor = record.parent;
    }
    Err(uncertified(0, "cyclic active parent chain"))
}

fn select_target(
    history: &SessionHistory,
    redo: bool,
) -> Result<&super::AcceptedRecord, Diagnostic> {
    let mut cursor = if redo {
        history.redo_head
    } else {
        history.active_tip
    };
    for _ in 0..=history.records.len() {
        let sequence = cursor.ok_or_else(|| {
            Diagnostic::new(
                if redo {
                    codes::ACTION_NOTHING_TO_REDO
                } else {
                    codes::ACTION_NOTHING_TO_UNDO
                },
                if redo {
                    "no command to redo"
                } else {
                    "no command to undo"
                },
            )
        })?;
        let record = history
            .record(sequence)
            .ok_or_else(|| uncertified(sequence, "invalid active parent"))?;
        if redo || record.action != ActionClass::TransparentQuery {
            return Ok(record);
        }
        cursor = record.parent;
    }
    Err(uncertified(0, "cyclic query parent chain"))
}

fn validate_queries(
    history: &SessionHistory,
    mut cursor: Option<u64>,
    base: Option<u64>,
) -> Result<(), Diagnostic> {
    for _ in 0..=history.records.len() {
        if cursor == base {
            return Ok(());
        }
        let sequence = cursor.ok_or_else(|| uncertified(0, "redo base is not on active branch"))?;
        let record = history
            .record(sequence)
            .ok_or_else(|| uncertified(sequence, "missing query parent"))?;
        if record.action != ActionClass::TransparentQuery
            || record.disposition != ReplayDisposition::Applied
        {
            return Err(uncertified(
                sequence,
                "redo intervening branch is not transparent",
            ));
        }
        cursor = record.parent;
    }
    Err(uncertified(0, "cyclic query branch"))
}
fn validate_segment(
    history: &SessionHistory,
    mut cursor: Option<u64>,
    base: Option<u64>,
    target: u64,
    disposition: ReplayDisposition,
) -> Result<(), Diagnostic> {
    let mut found = false;
    for _ in 0..=history.records.len() {
        if cursor == base {
            return if found {
                Ok(())
            } else {
                Err(uncertified(target, "target absent from segment"))
            };
        }
        let sequence = cursor.ok_or_else(|| uncertified(target, "segment does not reach base"))?;
        let record = history
            .record(sequence)
            .ok_or_else(|| uncertified(sequence, "missing segment parent"))?;
        if record.disposition != disposition
            || (sequence != target && record.action != ActionClass::TransparentQuery)
        {
            return Err(uncertified(
                sequence,
                "invalid segment disposition or class",
            ));
        }
        found |= sequence == target;
        cursor = record.parent;
    }
    Err(uncertified(target, "cyclic original segment"))
}
fn epoch_headroom(issued: u64, groups: usize) -> Result<(), Diagnostic> {
    u64::try_from(groups)
        .ok()
        .and_then(|groups| issued.checked_add(groups))
        .and_then(|n| n.checked_add(1))
        .ok_or_else(|| {
            Diagnostic::new(
                codes::ACTION_EPOCH_EXHAUSTED,
                "action cannot reserve all group epochs and one recovery epoch",
            )
        })?;
    Ok(())
}

pub(super) fn validate_original_groups(
    groups: &[sc_db::journal::Group],
    entry: u64,
    target: u64,
) -> Result<(), Diagnostic> {
    for (offset, group) in groups.iter().enumerate() {
        if entry
            .checked_add(offset as u64)
            .and_then(|n| n.checked_add(1))
            != Some(group.epoch.0)
        {
            return Err(uncertified(target, "targeted original group epoch differs"));
        }
    }
    Ok(())
}

fn validate_groups(
    db: &Db,
    evidence: UndoEvidence,
    target: u64,
    redo: bool,
) -> Result<usize, Diagnostic> {
    let UndoEvidence::DenseEpochSpan { entry, exit } = evidence else {
        return if evidence == UndoEvidence::NoGroups {
            Ok(0)
        } else {
            Err(uncertified(target, "uncertified original epochs"))
        };
    };
    let count = exit
        .checked_sub(entry)
        .and_then(|n| usize::try_from(n).ok())
        .ok_or_else(|| uncertified(target, "invalid epoch span"))?;
    let state = db.history_state();
    let start = if redo {
        Some(state.applied)
    } else {
        state.applied.checked_sub(count)
    }
    .ok_or_else(|| uncertified(target, "targeted original groups were pruned"))?;
    let groups = start
        .checked_add(count)
        .and_then(|end| state.groups.get(start..end))
        .ok_or_else(|| uncertified(target, "targeted original groups were pruned"))?;
    validate_original_groups(groups, entry, target)?;
    Ok(count)
}

#[allow(
    clippy::cast_possible_truncation,
    reason = "preflight checked these creation-order sequences against this vector and its usize indices"
)]
fn install(
    history: &mut SessionHistory,
    redo: bool,
    target: u64,
    segment_tip: u64,
    base: Option<u64>,
) {
    // All indices, classes and parent walks were checked before the first journal move.
    if redo {
        mark_segment(
            history,
            history.active_tip,
            base,
            ReplayDisposition::Abandoned,
        );
        mark_segment(history, Some(segment_tip), base, ReplayDisposition::Applied);
        let record = &mut history.records[(target - 1) as usize];
        history.redo_head = record.redo_next.take();
        record.redo_segment_tip = None;
        history.active_tip = Some(segment_tip);
    } else {
        mark_segment(history, Some(segment_tip), base, ReplayDisposition::Undone);
        let record = &mut history.records[(target - 1) as usize];
        record.redo_next = history.redo_head;
        record.redo_segment_tip = Some(segment_tip);
        history.redo_head = Some(target);
        history.active_tip = base;
    }
}
#[allow(
    clippy::cast_possible_truncation,
    reason = "preflight checked every immutable segment parent against this vector and its usize indices"
)]
fn mark_segment(
    history: &mut SessionHistory,
    mut cursor: Option<u64>,
    base: Option<u64>,
    disposition: ReplayDisposition,
) {
    while cursor != base {
        let Some(sequence) = cursor else { break };
        let record = &mut history.records[(sequence - 1) as usize];
        record.disposition = disposition;
        cursor = record.parent;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn action_epoch_headroom_checks_moves_and_rollback_even_without_groups() {
        assert!(epoch_headroom(u64::MAX - 3, 2).is_ok());
        for (issued, groups) in [(u64::MAX, 0), (u64::MAX - 2, 2)] {
            let error = epoch_headroom(issued, groups).unwrap_err();
            assert_eq!(error.code(), codes::ACTION_EPOCH_EXHAUSTED);
            assert_eq!(
                error.message,
                "action cannot reserve all group epochs and one recovery epoch"
            );
        }
    }
}
