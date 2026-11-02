//! Persistent checked execution against the Session's accepted live database.

use super::ExecutionAccess;
use super::interactive_history::{encode, evidence, normalized_settings};
use super::{
    AcceptedRecord, CheckedExecution, Event, EventBody, FactSet, Flow, Hook, Metric, Registry,
    ReplayDisposition, RunCx, RunOptions, SeqDiag, Session, SessionHistory, SessionHistoryPolicy,
    SessionViewStatus, Sink, Step, StepCx, StoredOrigin, Value, codes, finish_all, out_of,
    push_late,
};
use super::{RecordedBuild, ReplayEnvelope, ReplayExecution};
use crate::flow::StepPath;
use crate::prepare::prepare_seeded;
use crate::view::PublicationKind;
use sc_api::diag::Diagnostic;
use sc_api::event::StepStatus;
use sc_db::checkpoint::{CheckpointHash, state_seed};
use sc_view::ViewKey;

#[derive(Clone)]
pub(super) struct AcceptedSeed {
    pub(super) facts: FactSet,
    pub(super) hash: CheckpointHash,
    pub(super) origin: Option<StoredOrigin>,
}
impl AcceptedSeed {
    pub(super) fn empty() -> Self {
        Self {
            facts: FactSet::new(),
            hash: CheckpointHash::root(b"empty"),
            origin: None,
        }
    }
}

pub(super) struct Baseline {
    pub(super) number: u64,
    pub(super) hash: CheckpointHash,
}

struct ReplayReservation {
    revision: u64,
    encoded: Box<[u8]>,
    before_path: Option<Box<str>>,
    after_path: Box<str>,
}

struct CommandEntry {
    seed: AcceptedSeed,
    source: sc_db::DbSourceIdentity,
    generation: u32,
    issued: u64,
    design: u64,
    marker: super::Marker,
}
impl Baseline {
    pub(super) fn path(&self) -> Result<StepPath, Diagnostic> {
        recovery_path(self.number)
    }
}
pub(super) fn recovery_path(number: u64) -> Result<StepPath, Diagnostic> {
    StepPath::parse(&format!("session_recovery.r{number}"))
}

pub(super) struct RecoveryState {
    pub(super) next: u64,
    pub(super) pending: bool,
    pub(super) pending_hash: Option<CheckpointHash>,
    pub(super) current: Option<Baseline>,
    pub(super) cleanup: Option<Baseline>,
    pub(super) candidate: Option<Baseline>,
}
impl Default for RecoveryState {
    fn default() -> Self {
        Self {
            next: 1,
            pending: false,
            pending_hash: None,
            current: None,
            cleanup: None,
            candidate: None,
        }
    }
}
impl RecoveryState {
    /// Creators drain retired owners first, so at most two unreferenced owners exist.
    /// Reset and recovery retire into a vacant slot without I/O or changing either identity.
    pub(super) fn retire_current(&mut self) {
        assert!(
            self.current.is_none() || self.cleanup.is_none() || self.candidate.is_none(),
            "recovery retains at most two unreferenced baseline owners"
        );
        if self.current.is_none() {
            return;
        }
        if self.cleanup.is_none() {
            self.cleanup = self.current.take();
        } else {
            assert!(
                self.candidate.is_none(),
                "baseline retirement requires a vacant slot"
            );
            self.candidate = self.current.take();
        }
    }

    pub(super) fn retained(&self) -> bool {
        self.pending
            || self.pending_hash.is_some()
            || self.current.is_some()
            || self.cleanup.is_some()
            || self.candidate.is_some()
    }
}

/// Admission failures occur before command execution.
#[derive(Debug)]
pub enum InteractiveAdmissionError {
    StaleView,
    StaleCommandState,
    HistoryCapacity,
    RecordCapacity,
    Diagnostic(Box<Diagnostic>),
}
impl InteractiveAdmissionError {
    /// Projects a direct diagnostic when the admission case has one.
    #[must_use]
    pub fn diagnostic(&self) -> Option<Diagnostic> {
        match self {
            Self::Diagnostic(diagnostic) => Some((**diagnostic).clone()),
            Self::StaleCommandState => Some(Diagnostic::new(
                codes::ACTION_STATE_STALE,
                "expected logical command revision differs while the complete view matches",
            )),
            _ => None,
        }
    }
}
impl From<Diagnostic> for InteractiveAdmissionError {
    fn from(d: Diagnostic) -> Self {
        Self::Diagnostic(Box::new(d))
    }
}

/// Acceptance is independent of publication and sink delivery.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InteractiveDisposition {
    Accepted,
    Rejected,
}

/// Actual checkpoint restore outcome, independent of publication identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InteractiveRecovery {
    NotNeeded,
    Restored,
    Failed,
}

/// Whether the accepted state can admit another command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InteractiveReadiness {
    Ready,
    RecoveryBaselinePending,
    InvalidCurrent,
    Unavailable,
    Ended,
}

pub(crate) struct InteractiveState {
    pub key: Option<ViewKey>,
    pub command_state: Option<sc_view::CommandStateKey>,
    pub readiness: InteractiveReadiness,
    pub publication: SessionViewStatus,
}

/// Engine-owned result of one persistent checked command.
#[derive(Debug)]
pub struct InteractiveResult {
    pub disposition: InteractiveDisposition,
    pub recovery: InteractiveRecovery,
    pub readiness: InteractiveReadiness,
    pub output: Option<Value>,
    pub diagnostics: Vec<Diagnostic>,
    pub events: Vec<Event>,
    pub metrics: Vec<Metric>,
    pub key: Option<ViewKey>,
    pub command_state: Option<sc_view::CommandStateKey>,
    pub publication: SessionViewStatus,
    pub sink_error: Option<Diagnostic>,
}

impl Session {
    pub(crate) fn interactive_state(&self) -> InteractiveState {
        let publication = self.view_status();
        let readiness = if self.failed_checkpoint.is_some() || self.accepted.is_none() {
            InteractiveReadiness::InvalidCurrent
        } else if publication == SessionViewStatus::Ended {
            InteractiveReadiness::Ended
        } else if self.interactive.is_none()
            || self.views.is_none()
            || matches!(
                publication,
                SessionViewStatus::Ineligible | SessionViewStatus::Detached
            )
        {
            InteractiveReadiness::Unavailable
        } else if self.recovery.cleanup.is_some()
            || self.recovery.candidate.is_some()
            || (self.recovery.pending
                && self
                    .accepted
                    .as_ref()
                    .is_some_and(|seed| seed.origin.is_none()))
        {
            InteractiveReadiness::RecoveryBaselinePending
        } else {
            InteractiveReadiness::Ready
        };
        InteractiveState {
            key: self.canonical_command_key(),
            command_state: self.command_state_key(),
            readiness,
            publication,
        }
    }
    /// Enables an explicit bounded replay lifetime. Re-enabling preserves it.
    /// # Errors
    /// `APP1101` for an unsupported store, `APP1104` without trusted input,
    /// `APP1103` for invalid bounds, `APP1109` if metadata cannot be reserved,
    /// `APP1110` for an oversized input path or `APP1111` for a changed lifetime policy.
    pub fn enable_interactive(&mut self, policy: SessionHistoryPolicy) -> Result<(), Diagnostic> {
        if !self.store.supports_recovery_baselines() {
            return Err(Diagnostic::new(
                codes::RECOVERY_UNSUPPORTED,
                "store does not support recovery baselines",
            ));
        }
        if self.accepted.is_none() {
            return Err(unavailable());
        }
        if let Some(history) = &self.interactive {
            if history.policy != policy {
                return Err(Diagnostic::new(
                    codes::HISTORY_POLICY_CHANGED,
                    "cannot replace the policy of a retained Session history",
                ));
            }
            return Ok(());
        }
        SessionHistoryPolicy::new(policy.max_accepted_commands, policy.record_bytes)?;
        if self
            .accepted
            .as_ref()
            .and_then(|seed| seed.origin.as_ref())
            .is_some_and(|origin| origin.path.len() > policy.record_bytes)
        {
            return Err(Diagnostic::new(
                codes::HISTORY_ORIGIN_LIMIT,
                "accepted input path exceeds the explicit record byte limit",
            ));
        }
        let mut history = SessionHistory::new(policy)?;
        history.frontier = super::interactive_history::JournalFrontier::capture(&self.ctx.db);
        if let Some(key) = self.canonical_command_key() {
            history.design = key.design;
            history.generation = key.generation;
        }
        self.interactive = Some(history);
        Ok(())
    }

    /// Eligible actual canonical key, independent of publication admission.
    #[must_use]
    pub fn canonical_command_key(&self) -> Option<ViewKey> {
        self.accepted.as_ref()?;
        let views = self.views.as_ref()?;
        if !matches!(views.status, SessionViewStatus::Publication(_)) {
            return None;
        }
        let (generation, epoch, _) = self.ctx.db.command_revision();
        Some(ViewKey {
            session: views.session,
            design: views.design,
            generation,
            epoch: epoch.0,
            revision: 0,
        })
    }

    #[must_use]
    pub fn interactive_history(&self) -> Option<&SessionHistory> {
        self.interactive.as_ref()
    }

    #[must_use]
    pub fn accepted_facts(&self) -> Option<FactSet> {
        self.accepted.as_ref().map(|seed| seed.facts)
    }

    /// Actual replay owners, current seed path and fixed recovery metadata. Command
    /// checkpoint copies and temporary typed decoding are engine execution storage.
    #[must_use]
    pub fn interactive_retained_bytes(&self) -> Option<usize> {
        let history = self.interactive.as_ref()?;
        Some(
            std::mem::size_of::<Option<SessionHistory>>()
                + history.retained_bytes()
                + std::mem::size_of::<crate::buildid::BuildId>()
                + self.build.text.capacity()
                + std::mem::size_of::<Option<AcceptedSeed>>()
                + self
                    .accepted
                    .as_ref()
                    .and_then(|s| s.origin.as_ref())
                    .map_or(0, |o| o.path.len())
                + std::mem::size_of::<RecoveryState>(),
        )
    }

    /// Runs one assembled step against the accepted live database. All sinks finish.
    /// # Errors
    /// Stale keys, full history and invalid preparation refuse before execution.
    pub fn run_interactive(
        &mut self,
        expected: ViewKey,
        step: Step,
        opts: &RunOptions,
        sinks: &mut [Box<dyn Sink>],
    ) -> Result<InteractiveResult, InteractiveAdmissionError> {
        self.run_interactive_with_access(expected, step, opts, sinks, ExecutionAccess::ReadWrite)
    }

    pub(crate) fn run_interactive_with_access(
        &mut self,
        expected: ViewKey,
        step: Step,
        opts: &RunOptions,
        sinks: &mut [Box<dyn Sink>],
        access: ExecutionAccess,
    ) -> Result<InteractiveResult, InteractiveAdmissionError> {
        self.observe_begin(&step.command);
        let mut result = self.interactive_step(expected, step, opts, sinks, access);
        if let Err(InteractiveAdmissionError::Diagnostic(d)) = &result {
            self.observe_boundary(d);
        }
        let finished = finish_all(sinks);
        if let Err(d) = &finished {
            self.observe_boundary(d);
        }
        if let Ok(result) = &mut result
            && result.sink_error.is_none()
        {
            result.sink_error = finished.err();
        }
        let status = match &result {
            Ok(result)
                if result.events.iter().any(|e| {
                    matches!(
                        e.body,
                        EventBody::StepEnd {
                            status: StepStatus::Disabled,
                            ..
                        }
                    )
                }) =>
            {
                StepStatus::Disabled
            }
            Ok(result) if result.disposition == InteractiveDisposition::Accepted => StepStatus::Ok,
            _ => StepStatus::Failed,
        };
        self.observe_finish(status);
        result
    }

    fn admit_interactive(
        &self,
        expected: ViewKey,
        mut step: Step,
        opts: &RunOptions,
    ) -> Result<(Step, ReplayReservation), InteractiveAdmissionError> {
        if !self.store.supports_recovery_baselines() {
            return Err(Diagnostic::new(
                codes::RECOVERY_UNSUPPORTED,
                "store does not support recovery baselines",
            )
            .into());
        }
        let history = self.interactive.as_ref().ok_or_else(unavailable)?;
        if self.canonical_command_key().ok_or_else(unavailable)? != expected {
            return Err(InteractiveAdmissionError::StaleView);
        }
        let revision = super::interactive_actions::next_revision(history)?;
        if history.records.len() >= history.policy.max_accepted_commands {
            return Err(InteractiveAdmissionError::HistoryCapacity);
        }
        if opts.build != self.build {
            return Err(Diagnostic::new(
                codes::REPLAY_BUILD_MISMATCH,
                format!(
                    "interactive build `{}` (known={}) differs from Session build `{}` (known={})",
                    opts.build.text, opts.build.known, self.build.text, self.build.known
                ),
            )
            .into());
        }
        if opts.workers.identity() != self.workers.identity() {
            return Err(Diagnostic::new(
                codes::REPLAY_WORKERS_MISMATCH,
                "requested worker identity differs from the actual Session worker identity",
            )
            .into());
        }
        if step.input.is_some()
            || opts.from.is_some()
            || opts.to.is_some()
            || step.path.as_str().split('.').next() == Some("session_recovery")
            || history
                .records
                .iter()
                .any(|r| r.after_origin.path.as_ref() == step.path.as_str())
        {
            return Err(Diagnostic::new(codes::INTERACTIVE_STEP, "interactive step requires a fresh command path, no historical input or range, and no session_recovery namespace").into());
        }
        validate(&self.reg, &step)?;
        normalize(&self.reg, &mut step);
        let before_path = if self.recovery.pending {
            Some(
                self.recovery
                    .current
                    .as_ref()
                    .map_or_else(|| recovery_path(self.recovery.next), Baseline::path)?
                    .as_str()
                    .to_owned()
                    .into_boxed_str(),
            )
        } else {
            self.accepted
                .as_ref()
                .and_then(|seed| seed.origin.as_ref())
                .map(|o| o.path.clone())
        };
        let path_bytes = before_path
            .as_ref()
            .map_or(0, |p| p.len())
            .checked_add(step.path.as_str().len())
            .ok_or(InteractiveAdmissionError::RecordCapacity)?;
        let record_after_path: Box<str> = step.path.as_str().into();
        let envelope = ReplayEnvelope {
            step,
            execution: ReplayExecution {
                set: normalized_settings(&opts.set)?,
                hermetic: opts.hermetic,
                python: opts.python,
                build: RecordedBuild {
                    text: self.build.text.clone(),
                    known: self.build.known,
                },
                identity: crate::config::Identity::new(&self.build, &self.workers),
            },
        };
        let encoded = encode(&envelope, history.policy.record_bytes, path_bytes)
            .ok_or(InteractiveAdmissionError::RecordCapacity)?;
        Ok((
            envelope.step,
            ReplayReservation {
                revision,
                encoded,
                before_path,
                after_path: record_after_path,
            },
        ))
    }

    fn interactive_step(
        &mut self,
        expected: ViewKey,
        step: Step,
        opts: &RunOptions,
        sinks: &mut [Box<dyn Sink>],
        access: ExecutionAccess,
    ) -> Result<InteractiveResult, InteractiveAdmissionError> {
        let (step, reservation) = self.admit_interactive(expected, step, opts)?;
        // The complete retained owners and vector slot are admitted before any baseline write.
        self.ensure_recovery()?;
        let before = self.accepted.clone().ok_or_else(unavailable)?;
        let flow = Flow {
            knobs: toml::Table::new(),
            steps: vec![step],
        };
        let prepared = prepare_seeded(&self.reg, &flow, opts, before.facts, before.hash)?;
        let cx = RunCx::new(prepared.res.global(), opts.hermetic)?;
        let knobs = prepared.res.for_step(&self.reg, &flow, 0);
        let scx = StepCx::new(&knobs)?;
        let (generation, _, entry) = self.ctx.db.command_revision();
        let source = self.ctx.db.source_identity();
        let entry = CommandEntry {
            seed: before,
            source,
            generation,
            issued: entry.0,
            design: expected.design,
            marker: self.marker(),
        };
        let checkpoint = self.ctx.db.begin_command_checkpoint();
        let step = &flow.steps[0];
        let scratch = match self.step_scratch(step.path.as_str()) {
            Ok(path) => path,
            Err(d) => {
                checkpoint.accept();
                return Err(d.into());
            }
        };
        let live = self.live_for(&flow, 0);
        live.step_begin(&step.command);
        let mut execution = self.checked_execution(
            &cx,
            &flow,
            &prepared,
            0,
            0,
            entry.seed.facts,
            Vec::new(),
            knobs,
            scx,
            &scratch,
            entry.seed.origin.as_ref(),
            access,
            &live,
        );
        let (disposition, recovery) = if execution.failed {
            execution.output = None;
            let recovery = self.reject_interactive(
                checkpoint,
                entry.seed,
                &mut execution.diags,
                step.path.as_str(),
            );
            (InteractiveDisposition::Rejected, recovery)
        } else {
            checkpoint.accept();
            self.accept_interactive(&entry, reservation, step)?;
            let _ = std::fs::remove_dir_all(&scratch);
            (
                InteractiveDisposition::Accepted,
                InteractiveRecovery::NotNeeded,
            )
        };
        Ok(self.interactive_result(step, execution, disposition, recovery, sinks))
    }

    fn accept_interactive(
        &mut self,
        entry: &CommandEntry,
        reservation: ReplayReservation,
        step: &Step,
    ) -> Result<(), Diagnostic> {
        let after = self.accepted.as_ref().ok_or_else(unavailable)?;
        let undo = evidence(&self.ctx.db, &entry.source, entry.generation, entry.issued);
        let action = super::interactive_actions::classify(
            &self.reg,
            step,
            undo,
            entry.marker.same_as(&self.marker()),
            entry.seed.facts == after.facts,
        );
        let history = self.interactive.as_mut().ok_or_else(unavailable)?;
        if action != super::ActionClass::TransparentQuery {
            for record in &mut history.records {
                if record.disposition == ReplayDisposition::Undone {
                    record.disposition = ReplayDisposition::Abandoned;
                }
                record.redo_next = None;
                record.redo_segment_tip = None;
            }
            history.redo_head = None;
            self.ctx.db.discard_redo();
        }
        let sequence = history.records.len() as u64 + 1;
        history.records.push(AcceptedRecord {
            sequence,
            parent: history.active_tip,
            disposition: ReplayDisposition::Applied,
            before_facts: entry.seed.facts,
            after_facts: after.facts,
            before_hash: entry.seed.hash,
            after_hash: after.hash,
            before_origin: reservation.before_path.map(|path| StoredOrigin {
                path,
                hash: entry.seed.hash,
            }),
            after_origin: StoredOrigin {
                path: reservation.after_path,
                hash: after.hash,
            },
            before_design: entry.design,
            before_generation: entry.generation,
            after_design: self.views.as_ref().ok_or_else(unavailable)?.design,
            generation: self.ctx.db.command_revision().0,
            undo,
            action,
            redo_next: None,
            redo_segment_tip: None,
            encoded: reservation.encoded,
        });
        history.active_tip = Some(sequence);
        history.revision = reservation.revision;
        history.frontier = super::interactive_history::JournalFrontier::capture(&self.ctx.db);
        history.design = self.views.as_ref().ok_or_else(unavailable)?.design;
        history.generation = self.ctx.db.command_revision().0;
        if let Some(current) = &self.recovery.current {
            assert!(
                history
                    .records
                    .last()
                    .and_then(|record| record.before_origin.as_ref())
                    .is_some_and(|origin| origin.hash == current.hash
                        && origin
                            .path
                            .strip_prefix("session_recovery.r")
                            .and_then(|number| number.parse::<u64>().ok())
                            == Some(current.number)),
                "accepted record pins the current recovery baseline before transfer"
            );
        }
        self.recovery.current = None; // now referenced by the accepted record
        self.recovery.pending = false;
        self.recovery.pending_hash = None;
        if let Some(views) = &mut self.views {
            views.publish(&self.ctx.db, PublicationKind::Accepted);
        }
        Ok(())
    }

    fn interactive_result(
        &mut self,
        step: &Step,
        execution: CheckedExecution,
        disposition: InteractiveDisposition,
        recovery: InteractiveRecovery,
        sinks: &mut [Box<dyn Sink>],
    ) -> InteractiveResult {
        let out = out_of(
            step,
            execution.diags,
            execution.metrics,
            execution.backends,
            execution.failed,
            execution.output,
        );
        let diagnostics = out
            .events
            .iter()
            .filter_map(|event| match &event.body {
                EventBody::Diagnostic { diagnostic, .. } => Some((**diagnostic).clone()),
                _ => None,
            })
            .collect();
        let mut sink_error = None;
        for sink in sinks {
            for result in [sink.events(&out.events), sink.metrics(&out.metrics)] {
                if let Err(d) = result {
                    self.observe_boundary(&d);
                    if sink_error.is_none() {
                        sink_error = Some(d);
                    }
                }
            }
        }
        let state = self.interactive_state();
        InteractiveResult {
            disposition,
            recovery,
            readiness: state.readiness,
            output: out.output,
            diagnostics,
            events: out.events,
            metrics: out.metrics,
            key: state.key,
            command_state: state.command_state,
            publication: state.publication,
            sink_error,
        }
    }

    pub(super) fn reject_interactive(
        &mut self,
        mut checkpoint: sc_db::CommandCheckpoint,
        before: AcceptedSeed,
        diags: &mut Vec<SeqDiag>,
        path: &str,
    ) -> InteractiveRecovery {
        match checkpoint.restore(&mut self.ctx.db) {
            Ok(_) => {
                let facts = before.facts;
                let mut before = before;
                before.origin = None;
                self.accepted = Some(before);
                self.recovery.pending = true;
                self.recovery.pending_hash = None;
                self.recovery.retire_current();
                match state_seed(&self.ctx.db, facts) {
                    Ok(hash) => self.recovery.pending_hash = Some(hash),
                    Err(error) => {
                        let d = error.into();
                        self.observe_boundary(&d);
                        push_late(diags, d, path);
                    }
                }
                if let Some(views) = &mut self.views {
                    views.source_changed(&mut self.ctx.db);
                    views.publish(&self.ctx.db, PublicationKind::Restored);
                }
                InteractiveRecovery::Restored
            }
            Err(error) => {
                self.accepted = None;
                let diagnostic = Diagnostic::new(codes::COMMAND_RECOVERY, error.to_string());
                self.observe_boundary(&diagnostic);
                push_late(diags, diagnostic, path);
                if let Some(views) = &mut self.views {
                    views.invalidate();
                }
                self.failed_checkpoint = Some(checkpoint);
                InteractiveRecovery::Failed
            }
        }
    }

    pub(super) fn ensure_recovery(&mut self) -> Result<(), Diagnostic> {
        if let Some(cleanup) = &self.recovery.cleanup {
            self.store
                .discard_recovery_baseline(&cleanup.path()?, cleanup.hash)?;
            self.recovery.cleanup = None;
        }
        if let Some(candidate) = &self.recovery.candidate {
            self.store
                .discard_recovery_baseline(&candidate.path()?, candidate.hash)?;
            self.recovery.candidate = None;
        }
        if !self.recovery.pending {
            return Ok(());
        }
        let seed = self.accepted.as_ref().ok_or_else(unavailable)?;
        let hash = match self.recovery.pending_hash {
            Some(hash) => hash,
            None => state_seed(&self.ctx.db, seed.facts)?,
        };
        self.recovery.pending_hash = Some(hash);
        if self.recovery.current.is_none() {
            assert!(
                self.recovery.cleanup.is_none() && self.recovery.candidate.is_none(),
                "baseline creation follows complete retired-owner cleanup"
            );
            let next = self.recovery.next.checked_add(1).ok_or_else(|| {
                Diagnostic::new(
                    codes::RECOVERY_SEQUENCE,
                    "Session recovery baseline identity counter exhausted",
                )
            })?;
            self.recovery.current = Some(Baseline {
                number: self.recovery.next,
                hash,
            });
            self.recovery.next = next;
        }
        let baseline = self.recovery.current.as_ref().ok_or_else(unavailable)?;
        let path = baseline.path()?;
        self.store
            .save_recovery_baseline(&path, baseline.hash, seed.facts, &self.ctx.db)?;
        self.accepted = Some(AcceptedSeed {
            facts: seed.facts,
            hash,
            origin: Some(StoredOrigin {
                path: path.as_str().into(),
                hash,
            }),
        });
        Ok(())
    }

    pub(super) fn reset_recovery_input(&mut self) {
        self.recovery.retire_current();
        self.recovery.pending = false;
        self.recovery.pending_hash = None;
        self.failed_checkpoint = None;
    }
}

pub(super) fn unavailable() -> Diagnostic {
    Diagnostic::new(
        codes::INTERACTIVE_UNAVAILABLE,
        "Session has no eligible trusted accepted input or persistent history",
    )
}

fn validate(reg: &Registry, step: &Step) -> Result<(), Diagnostic> {
    let check = |id: &str, params: &Value| {
        reg.command(id)
            .ok_or_else(|| {
                Diagnostic::new(
                    codes::STEP_COMMAND,
                    format!("command `{id}` is not registered"),
                )
            })?
            .validate_json(params)
    };
    check(&step.command, &step.params)?;
    for hook in step.pre.iter().chain(&step.post) {
        if let Hook::Command { command, params } = hook {
            check(command, &Value::Object(params.clone()))?;
        }
    }
    Ok(())
}

fn normalize(reg: &Registry, step: &mut Step) {
    let paths = |id: &str, params: &mut Value| {
        if let Some(command) = reg.command(id) {
            let meta = command.meta();
            crate::normalize::absolutize(params, meta.inputs.iter().chain(meta.outputs));
        }
    };
    paths(&step.command, &mut step.params);
    for hook in step.pre.iter_mut().chain(&mut step.post) {
        if let Hook::Command { command, params } = hook {
            let mut value = Value::Object(std::mem::take(params));
            paths(command, &mut value);
            if let Value::Object(map) = value {
                *params = map;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::buildid::BuildId;
    use crate::view::metadata::FrozenMetadataPolicy;
    use sc_worker::Workers;
    use std::sync::Arc;

    #[derive(serde::Deserialize, schemars::JsonSchema)]
    #[serde(rename_all = "snake_case")]
    enum ReadonlyAction {
        Commit,
        Replace,
        Compact,
        Reserve,
        Query,
        Observed,
    }
    #[derive(serde::Deserialize, schemars::JsonSchema)]
    struct ReadonlyParams {
        /// The deliberate design action.
        action: ReadonlyAction,
    }
    struct ReadonlyQuery;
    impl sc_api::command::Command<sc_kernel::Ctx> for ReadonlyQuery {
        type Params = ReadonlyParams;
        type Output = u32;
        fn meta(&self) -> sc_api::command::CommandMeta {
            sc_api::command::CommandMeta::new(
                "test.readonly",
                "Exercise the design read-only boundary.",
                sc_api::command::CommandKind::Query,
                sc_api::command::Stability::Experimental,
                &[],
                &[],
            )
            .with_stub_help()
            .with_optional_phases(&["integration"])
        }
        fn run(&self, ctx: &mut sc_kernel::Ctx, params: ReadonlyParams) -> Result<u32, Diagnostic> {
            match params.action {
                ReadonlyAction::Commit => {
                    let mut txn = ctx.db.begin();
                    txn.add_module("committed");
                    let _ = txn.commit("misclassified query");
                }
                ReadonlyAction::Replace => ctx.db = sc_db::Db::new(),
                ReadonlyAction::Compact => {
                    ctx.db.compact()?;
                }
                ReadonlyAction::Reserve => {
                    ctx.db.begin().add_module("reserved");
                }
                ReadonlyAction::Query => (),
                ReadonlyAction::Observed => {
                    let _phase = ctx.env.live.phase("integration");
                    ctx.env.events.metric(None, "integration.value", 7.0);
                    ctx.env.emit(Diagnostic::new(
                        sc_api::diag::API0005,
                        "integration observation",
                    ));
                }
            }
            Ok(ctx.db.snapshot().design.modules.len())
        }
    }
    pub(super) fn readonly_fixture() -> (
        Session,
        crate::view::ViewCatalog,
        RunOptions,
        tempfile::TempDir,
    ) {
        use sc_api::command::Registry as _;
        let build = BuildId::from_parts("0.0.0", Some("abc"), false);
        let registry = Arc::new(
            Registry::standard_with_extra(&build, |registry| registry.add(Box::new(ReadonlyQuery)))
                .unwrap(),
        );
        let options = RunOptions {
            from: None,
            to: None,
            set: Vec::new(),
            hermetic: false,
            python: false,
            build: build.clone(),
            workers: Workers::default(),
        };
        let limits = sc_view::limits::Limits::default();
        let (catalog, publisher) = crate::view::ViewCatalog::new_with_metadata(
            &limits,
            crate::view::ViewConfig {
                handoff_slots: 4,
                anchors: 4,
                poll_interval: std::time::Duration::from_millis(1),
            },
            Arc::new(crate::view::SystemClock::default()),
            FrozenMetadataPolicy::from_limits(&limits, 100_000).unwrap(),
            None,
        )
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let run = crate::rundir::RunDir::create(&dir.path().join("run")).unwrap();
        let mut session = Session::new(registry, build.clone(), &options.workers)
            .unwrap()
            .with_views(publisher)
            .unwrap();
        session
            .replace_store(Box::new(crate::store::CheckpointStore::new(
                &run,
                None,
                &build,
                &options.workers,
                false,
            )))
            .unwrap();
        session
            .enable_interactive(SessionHistoryPolicy::new(4, 1_048_576).unwrap())
            .unwrap();
        (session, catalog, options, dir)
    }
    pub(super) fn readonly_step(action: &str) -> Step {
        Step {
            path: StepPath::parse("command").unwrap(),
            command: "test.readonly".into(),
            params: serde_json::json!({"action":action}),
            knobs: toml::Table::new(),
            enabled: true,
            input: None,
            pre: Vec::new(),
            post: Vec::new(),
        }
    }
    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "one Session fixture follows sink and early admission receipt authority"
    )]
    fn observation_sink_and_early_boundary_receipts_preserve_actual_authority() {
        use sc_view::observation::{
            DiagnosticOrigin, ObservationBody, ObservationsQuery, ObservedStepState,
        };
        struct Fails;
        impl Sink for Fails {
            fn events(&mut self, _: &[Event]) -> Result<(), Diagnostic> {
                Err(Diagnostic::new(sc_io::IO0002, "secret sink write"))
            }
            fn finish(&mut self) -> Result<(), Diagnostic> {
                Err(Diagnostic::new(sc_api::diag::API0001, "secret sink finish"))
            }
        }
        let (mut session, catalog, options, _dir) = readonly_fixture();
        let limits = sc_view::limits::Limits::default();
        let identity = session.view_session().unwrap();
        let (writer, reader) = crate::view::telemetry::Telemetry::new(
            identity,
            Arc::clone(&session.reg),
            &limits,
            &catalog.budget(),
        )
        .unwrap();
        session.attach_observations(writer);
        let key = session.canonical_command_key().unwrap();
        let result = session
            .run_interactive(
                key,
                readonly_step("query"),
                &options,
                &mut [Box::new(Fails)],
            )
            .unwrap();
        assert_eq!(result.disposition, InteractiveDisposition::Accepted);
        assert_eq!(result.key, Some(key));
        assert_eq!(result.diagnostics.len(), 0, "{:?}", result.diagnostics);
        let sink_error = result.sink_error.unwrap();
        assert_eq!(sink_error.code(), sc_io::IO0002);
        assert_eq!(sink_error.message, "secret sink write");
        let query = |reader: &crate::view::telemetry::TelemetryReader| {
            let page = reader
                .query(
                    &ObservationsQuery {
                        session: identity,
                        after: 0,
                        limit: 100,
                    },
                    &limits,
                    &sc_kernel::Job::default(),
                )
                .unwrap();
            serde_json::from_slice::<sc_view::observation::ObservationPage>(
                &serde_json::to_vec(&page).unwrap(),
            )
            .unwrap()
        };
        let page = query(&reader);
        assert_eq!(page.current.state, ObservedStepState::Ok);
        assert_eq!(page.current.key, Some(key));
        let receipts = page
            .records
            .iter()
            .filter_map(|r| match &r.body {
                ObservationBody::AcceptedDiagnostic { diagnostic, .. } => Some(diagnostic),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            receipts
                .iter()
                .map(|d| (d.code.as_str(), d.id.origin, d.id.seq))
                .collect::<Vec<_>>(),
            [
                ("IO0002", DiagnosticOrigin::Boundary, 0),
                ("API0001", DiagnosticOrigin::Boundary, 1)
            ]
        );
        let mut wrong = options.clone();
        wrong.build = BuildId::from_parts("99.0.0", None, false);
        let error = session
            .run_interactive(key, readonly_step("query"), &wrong, &mut [])
            .unwrap_err();
        let InteractiveAdmissionError::Diagnostic(diagnostic) = error else {
            panic!("expected build diagnostic")
        };
        assert_eq!(diagnostic.code(), codes::REPLAY_BUILD_MISMATCH);
        assert!(diagnostic.message.contains("differs from Session build"));
        let page = query(&reader);
        assert_eq!(page.current.state, ObservedStepState::Failed);
        assert_eq!(page.current.key, session.canonical_command_key());
        assert_eq!(page.current.attempt, Some(2));
        let receipts = page
            .records
            .iter()
            .filter_map(|r| match &r.body {
                ObservationBody::AcceptedDiagnostic { diagnostic, .. }
                    if diagnostic.id.attempt == 2 =>
                {
                    Some(diagnostic)
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(receipts.len(), 1);
        assert_eq!(receipts[0].id.origin, DiagnosticOrigin::Boundary);
        assert_eq!(receipts[0].id.seq, 0);
        assert_eq!(receipts[0].code, codes::REPLAY_BUILD_MISMATCH.as_str());
    }

    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "one Session follows actual accepted, restored and unavailable authority transitions"
    )]
    fn observation_boundary_keys_follow_accepted_restored_and_unavailable_authority() {
        use sc_view::observation::{ObservationBody, ObservationsQuery, ObservedStepState};
        let (mut session, catalog, options, _dir) = readonly_fixture();
        let limits = sc_view::limits::Limits::default();
        let identity = session.view_session().unwrap();
        let (writer, reader) = crate::view::telemetry::Telemetry::new(
            identity,
            Arc::clone(&session.reg),
            &limits,
            &catalog.budget(),
        )
        .unwrap();
        session.attach_observations(writer);
        let input = session.canonical_command_key().unwrap();
        let mut first = readonly_step("commit");
        first.path = StepPath::parse("first").unwrap();
        let accepted = session
            .run_interactive(input, first, &options, &mut [])
            .unwrap();
        assert_eq!(accepted.disposition, InteractiveDisposition::Accepted);
        let accepted_key = accepted.key.unwrap();
        assert_ne!(accepted_key, input);
        let mut second = readonly_step("commit");
        second.path = StepPath::parse("second").unwrap();
        let restored = session
            .run_interactive_with_access(
                accepted_key,
                second,
                &options,
                &mut [],
                ExecutionAccess::DesignReadOnly,
            )
            .unwrap();
        assert_eq!(restored.disposition, InteractiveDisposition::Rejected);
        assert_eq!(restored.recovery, InteractiveRecovery::Restored);
        let restored_key = restored.key.unwrap();
        assert_eq!(Some(restored_key), session.canonical_command_key());
        let page = reader
            .query(
                &ObservationsQuery {
                    session: identity,
                    after: 0,
                    limit: 100,
                },
                &limits,
                &sc_kernel::Job::default(),
            )
            .unwrap();
        let page: sc_view::observation::ObservationPage =
            serde_json::from_slice(&serde_json::to_vec(&page).unwrap()).unwrap();
        let running = page
            .records
            .iter()
            .find(|r| {
                r.attempt == Some(1)
                    && matches!(
                        r.body,
                        ObservationBody::StepState {
                            state: ObservedStepState::Running,
                            ..
                        }
                    )
            })
            .unwrap();
        assert_eq!(running.view, Some(input));
        let progress = page
            .records
            .iter()
            .find(|r| r.attempt == Some(1) && matches!(r.body, ObservationBody::Progress { .. }))
            .unwrap();
        assert_eq!(progress.view, Some(input));
        let accepted = page
            .records
            .iter()
            .find(|r| {
                r.attempt == Some(1)
                    && matches!(
                        r.body,
                        ObservationBody::StepState {
                            state: ObservedStepState::Ok,
                            ..
                        }
                    )
            })
            .unwrap();
        assert_eq!(accepted.view, Some(accepted_key));
        let rejected = page
            .records
            .iter()
            .find(|r| {
                r.attempt == Some(2)
                    && matches!(
                        r.body,
                        ObservationBody::StepState {
                            state: ObservedStepState::Failed,
                            ..
                        }
                    )
            })
            .unwrap();
        assert_eq!(rejected.view, Some(restored_key));
        assert!(
            page.records
                .iter()
                .any(|r| r.view.is_some_and(|key| Some(key) != page.current.key))
        );
        session.observe_begin("test.readonly");
        let before = session.accepted.clone().unwrap();
        let mut checkpoint = session.ctx.db.begin_command_checkpoint();
        checkpoint.restore(&mut session.ctx.db).unwrap();
        assert_eq!(
            session.reject_interactive(checkpoint, before, &mut Vec::new(), "command"),
            InteractiveRecovery::Failed
        );
        session.observe_finish(StepStatus::Failed);
        let page = reader
            .query(
                &ObservationsQuery {
                    session: identity,
                    after: 0,
                    limit: 100,
                },
                &limits,
                &sc_kernel::Job::default(),
            )
            .unwrap();
        let page: sc_view::observation::ObservationPage =
            serde_json::from_slice(&serde_json::to_vec(&page).unwrap()).unwrap();
        assert_eq!(page.current.key, None);
        assert_eq!(
            page.current.readiness,
            sc_view::response::Readiness::InvalidCurrent
        );
        let last = page.records.last().unwrap();
        assert_eq!(last.view, None);
        assert!(matches!(
            last.body,
            ObservationBody::StepState {
                state: ObservedStepState::Failed,
                ..
            }
        ));
        for record in &page.records {
            if matches!(
                record.body,
                ObservationBody::DiagnosticPreview { .. }
                    | ObservationBody::AcceptedDiagnostic { .. }
                    | ObservationBody::Gap { .. }
            ) {
                assert_eq!(record.view, None);
            }
        }
    }
    #[test]
    fn readonly_boundary_rejects_commit_replace_compact_and_dropped_reservations_before_save() {
        for action in ["commit", "replace", "compact", "reserve"] {
            let (mut session, _catalog, options, dir) = readonly_fixture();
            let key = session.canonical_command_key().unwrap();
            let facts = session.accepted_facts();
            let result = session
                .run_interactive_with_access(
                    key,
                    readonly_step(action),
                    &options,
                    &mut [],
                    ExecutionAccess::DesignReadOnly,
                )
                .unwrap();
            assert_eq!(
                result.disposition,
                InteractiveDisposition::Rejected,
                "{action}"
            );
            assert_eq!(result.recovery, InteractiveRecovery::Restored, "{action}");
            assert_eq!(
                result.readiness,
                InteractiveReadiness::RecoveryBaselinePending,
                "{action}"
            );
            assert!(result.output.is_none());
            let error = result
                .diagnostics
                .iter()
                .find(|diagnostic| diagnostic.code().as_str() == "APP1115")
                .unwrap();
            assert_eq!(
                error.message,
                "command changed the design across a read-only execution boundary"
            );
            assert_eq!(session.accepted_facts(), facts);
            assert!(session.interactive_history().unwrap().records().is_empty());
            assert!(session.db().history().is_empty());
            assert_eq!(session.db().snapshot().design.modules.len(), 0);
            assert!(!dir.path().join("run/checkpoints/command.sckpt").exists());
            assert!(!dir.path().join("run/checkpoints/command.alias").exists());
        }
    }
    #[test]
    fn ordinary_query_keeps_readwrite_behavior_and_readonly_query_succeeds() {
        let (mut session, _catalog, options, _dir) = readonly_fixture();
        let result = session
            .run_interactive(
                session.canonical_command_key().unwrap(),
                readonly_step("commit"),
                &options,
                &mut [],
            )
            .unwrap();
        assert_eq!(
            result.disposition,
            InteractiveDisposition::Accepted,
            "{:?}",
            result.diagnostics
        );
        assert_eq!(result.recovery, InteractiveRecovery::NotNeeded);
        let mut step = readonly_step("query");
        step.path = StepPath::parse("query").unwrap();
        let result = session
            .run_interactive_with_access(
                session.canonical_command_key().unwrap(),
                step,
                &options,
                &mut [],
                ExecutionAccess::DesignReadOnly,
            )
            .unwrap();
        assert_eq!(result.disposition, InteractiveDisposition::Accepted);
        assert_eq!(result.output, Some(serde_json::json!(1)));
    }

    #[test]
    fn stale_key_is_rejected_before_output_file_or_epoch_change() {
        let (mut session, _catalog, options, dir) = readonly_fixture();
        let output = dir.path().join("stale.def");
        let mut step = readonly_step("query");
        step.command = "io.write_def".into();
        step.params = serde_json::json!({"out":output,"def_version":"5.8"});
        let before = session.db().command_revision();
        let facts = session.accepted_facts();
        let key = session.canonical_command_key().unwrap();
        assert!(matches!(
            session.run_interactive_with_access(
                ViewKey {
                    epoch: key.epoch + 1,
                    ..key
                },
                step,
                &options,
                &mut [],
                ExecutionAccess::DesignReadOnly
            ),
            Err(InteractiveAdmissionError::StaleView)
        ));
        assert!(!output.exists());
        assert_eq!(session.db().command_revision(), before);
        assert_eq!(session.accepted_facts(), facts);
        assert!(session.interactive_history().unwrap().records().is_empty());
        assert!(!session.recovery.pending);
        assert!(session.recovery.current.is_none());
    }
    #[test]
    fn restored_and_accepted_outcomes_do_not_infer_failure_from_ended_key() {
        for reject in [false, true] {
            let (mut session, _catalog, options, _dir) = readonly_fixture();
            let key = session.canonical_command_key().unwrap();
            session.views.as_mut().unwrap().design = u64::MAX;
            let expected = ViewKey {
                design: u64::MAX,
                ..key
            };
            let result = session
                .run_interactive_with_access(
                    expected,
                    readonly_step("replace"),
                    &options,
                    &mut [],
                    if reject {
                        ExecutionAccess::DesignReadOnly
                    } else {
                        ExecutionAccess::ReadWrite
                    },
                )
                .unwrap();
            assert_eq!(result.key, None);
            assert_eq!(result.readiness, InteractiveReadiness::Ended);
            assert_eq!(result.publication, SessionViewStatus::Ended);
            assert_eq!(
                result.recovery,
                if reject {
                    InteractiveRecovery::Restored
                } else {
                    InteractiveRecovery::NotNeeded
                }
            );
            assert_eq!(
                result.disposition,
                if reject {
                    InteractiveDisposition::Rejected
                } else {
                    InteractiveDisposition::Accepted
                }
            );
        }
    }
    #[test]
    fn materialized_baseline_is_ready_after_preparation_refusal_despite_pending_flag() {
        let (mut session, _catalog, options, _dir) = readonly_fixture();
        let result = session
            .run_interactive_with_access(
                session.canonical_command_key().unwrap(),
                readonly_step("commit"),
                &options,
                &mut [],
                ExecutionAccess::DesignReadOnly,
            )
            .unwrap();
        assert_eq!(
            result.readiness,
            InteractiveReadiness::RecoveryBaselinePending
        );
        let mut step = readonly_step("query");
        step.path = StepPath::parse("missing_facts").unwrap();
        step.command = "place.check".into();
        step.params = serde_json::json!({"require":"legal"});
        let error = session
            .run_interactive_with_access(
                session.canonical_command_key().unwrap(),
                step,
                &options,
                &mut [],
                ExecutionAccess::DesignReadOnly,
            )
            .unwrap_err();
        let InteractiveAdmissionError::Diagnostic(error) = error else {
            panic!("expected missing-facts diagnostic")
        };
        assert_eq!(error.code().as_str(), "APP0701");
        assert!(session.recovery.pending);
        assert!(session.accepted.as_ref().unwrap().origin.is_some());
        assert_eq!(
            session.interactive_state().readiness,
            InteractiveReadiness::Ready
        );
    }

    #[test]
    fn recovery_sequence_exhaustion_has_its_own_diagnostic_without_a_file_owner() {
        let build = BuildId::from_parts("0.0.0", Some("abc"), false);
        let mut session = Session::new(
            Arc::new(Registry::standard(&build).unwrap()),
            build,
            &Workers::default(),
        )
        .unwrap();
        session.recovery.pending = true;
        session.recovery.next = u64::MAX;
        let error = session.ensure_recovery().unwrap_err();
        assert_eq!(error.code().as_str(), "APP1108");
        assert!(error.message.contains("identity counter exhausted"));
        assert!(session.recovery.current.is_none());
    }
    #[test]
    fn rollback_failure_keeps_original_diagnostic_and_revokes_command_authority() {
        let build = BuildId::from_parts("0.0.0", Some("abc"), false);
        let reg = Arc::new(Registry::standard(&build).unwrap());
        let limits = sc_view::limits::Limits::default();
        let (catalog, publisher) = crate::view::ViewCatalog::new_with_metadata(
            &limits,
            crate::view::ViewConfig {
                handoff_slots: 2,
                anchors: 2,
                poll_interval: std::time::Duration::from_millis(1),
            },
            Arc::new(crate::view::SystemClock::default()),
            FrozenMetadataPolicy::from_limits(&limits, 100_000).unwrap(),
            None,
        )
        .unwrap();
        let mut session = Session::new(reg, build, &Workers::default())
            .unwrap()
            .with_views(publisher)
            .unwrap();
        session
            .enable_interactive(SessionHistoryPolicy::new(2, 1024).unwrap())
            .unwrap();
        let key = session.canonical_command_key().unwrap();
        let before = session.accepted.clone().unwrap();
        let mut checkpoint = session.ctx.db.begin_command_checkpoint();
        checkpoint.restore(&mut session.ctx.db).unwrap();
        let mut diags = Vec::new();
        push_late(
            &mut diags,
            Diagnostic::new(sc_api::diag::API0001, "original failure"),
            "a",
        );
        session.reject_interactive(checkpoint, before, &mut diags, "a");
        assert_eq!(diags[0].2.message, "original failure");
        assert_eq!(diags[1].2.code().as_str(), "APP1106");
        assert!(diags[1].2.message.contains("already resolved"));
        assert!(session.failed_checkpoint.is_some());
        assert!(session.accepted.is_none());
        assert_eq!(session.canonical_command_key(), None);
        assert_eq!(session.view_status(), SessionViewStatus::Ineligible);
        assert_eq!(session.retry_views(), SessionViewStatus::Ineligible);
        catalog.synchronize();
        assert!(catalog.acquire_latest(crate::view::ClientId(1)).is_err());
        assert_ne!(session.canonical_command_key(), Some(key));
    }

    #[test]
    fn recovery_observation_reports_restore_failure_without_key_inference() {
        let build = BuildId::from_parts("0.0.0", Some("abc"), false);
        let mut session = Session::new(
            Arc::new(Registry::standard(&build).unwrap()),
            build,
            &Workers::default(),
        )
        .unwrap();
        let before = session.accepted.clone().unwrap();
        let mut checkpoint = session.ctx.db.begin_command_checkpoint();
        checkpoint.restore(&mut session.ctx.db).unwrap();
        assert_eq!(
            session.reject_interactive(checkpoint, before, &mut Vec::new(), "a"),
            InteractiveRecovery::Failed
        );
        assert_eq!(
            session.interactive_state().readiness,
            InteractiveReadiness::InvalidCurrent
        );
    }
    struct CountCommand {
        id: &'static str,
        kind: sc_api::command::CommandKind,
        undoable: bool,
        calls: Arc<std::sync::atomic::AtomicUsize>,
    }
    impl sc_api::command::Command<sc_kernel::Ctx> for CountCommand {
        type Params = ReadonlyParams;
        type Output = ();
        fn meta(&self) -> sc_api::command::CommandMeta {
            let meta = sc_api::command::CommandMeta::new(
                self.id,
                "Exercise whole-command actions.",
                self.kind,
                sc_api::command::Stability::Experimental,
                &[],
                &[],
            )
            .with_undoable(self.undoable)
            .with_stub_help();
            if self.id == "test.consumer" {
                meta.with_facts(&[sc_api::fact::Fact::Constraints], &[], &[])
            } else if self.kind == sc_api::command::CommandKind::Mutation {
                meta.with_facts(&[], &[sc_api::fact::Fact::Constraints], &[])
            } else {
                meta
            }
        }
        fn run(&self, ctx: &mut sc_kernel::Ctx, p: ReadonlyParams) -> Result<(), Diagnostic> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            match p.action {
                ReadonlyAction::Commit => {
                    for label in ["first", "middle", "last"] {
                        let mut tx = ctx.db.begin();
                        let module = tx.add_module(label);
                        let inst =
                            tx.add_inst(label, module, sc_db::tables::MasterRef::Module(module))?;
                        let x = match label {
                            "first" => 10,
                            "middle" => 20,
                            _ => 30,
                        };
                        tx.place(
                            inst,
                            sc_core::geom::Point { x, y: 5 },
                            sc_core::geom::Orient::N,
                            sc_db::tables::PlaceStatus::Placed,
                        )?;
                        let _ = tx.commit(label);
                    }
                }
                ReadonlyAction::Replace => ctx.db = sc_db::Db::new(),
                _ => (),
            }
            Ok(())
        }
    }
    fn action_fixture() -> (
        Session,
        crate::view::ViewCatalog,
        RunOptions,
        tempfile::TempDir,
        Arc<std::sync::atomic::AtomicUsize>,
    ) {
        use sc_api::command::{CommandKind, Registry as _};
        let (mut session, catalog, options, dir) = readonly_fixture();
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        session.reg = Arc::new(
            Registry::standard_with_extra(&options.build, |registry| {
                for (id, kind, undoable) in [
                    ("test.mutation", CommandKind::Mutation, true),
                    ("test.barrier", CommandKind::Mutation, false),
                    ("test.count_query", CommandKind::Query, false),
                    ("test.fact_query", CommandKind::Query, false),
                    ("test.consumer", CommandKind::Query, false),
                ] {
                    registry.add(Box::new(CountCommand {
                        id,
                        kind,
                        undoable,
                        calls: Arc::clone(&calls),
                    }));
                }
            })
            .unwrap(),
        );
        (session, catalog, options, dir, calls)
    }
    fn action_step(path: &str, command: &str, action: &str) -> Step {
        let mut step = readonly_step(action);
        step.path = StepPath::parse(path).unwrap();
        step.command = command.into();
        step
    }
    fn accept_action_step(
        session: &mut Session,
        options: &RunOptions,
        path: &str,
        command: &str,
        action: &str,
    ) {
        let result = session
            .run_interactive(
                session.canonical_command_key().unwrap(),
                action_step(path, command, action),
                options,
                &mut [],
            )
            .unwrap();
        assert_eq!(
            result.disposition,
            InteractiveDisposition::Accepted,
            "{:?}",
            result.diagnostics
        );
    }
    #[test]
    fn ordinary_command_revision_exhaustion_precedes_effects() {
        let (mut session, _catalog, options, dir, calls) = action_fixture();
        session.interactive.as_mut().unwrap().revision = u64::MAX;
        session.recovery.pending = true;
        let token = session.command_state_key();
        for command in ["test.mutation", "test.count_query"] {
            let error = session
                .run_interactive(
                    session.canonical_command_key().unwrap(),
                    action_step("refused", command, "commit"),
                    &options,
                    &mut [],
                )
                .unwrap_err();
            let InteractiveAdmissionError::Diagnostic(d) = error else {
                panic!("diagnostic required")
            };
            assert_eq!(d.code(), codes::ACTION_REVISION_EXHAUSTED);
            assert_eq!(
                d.message,
                "logical command revision exhausted before effects"
            );
            assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0);
            assert_eq!(session.command_state_key(), token);
            assert!(session.interactive_history().unwrap().records().is_empty());
            assert!(session.db().history().is_empty());
            assert!(session.recovery.current.is_none());
            assert!(matches!(
                &session.scratch,
                super::super::Scratch::Temp(None)
            ));
            assert_eq!(
                std::fs::read_dir(dir.path().join("run/checkpoints"))
                    .unwrap()
                    .count(),
                0
            );
        }
    }
    #[test]
    fn source_changed_command_keeps_monotonic_revision_and_reenable_acquire_preserve_counter() {
        let (mut session, _catalog, options, _dir, _calls) = action_fixture();
        accept_action_step(&mut session, &options, "a", "test.mutation", "commit");
        let first = session.command_state_key().unwrap();
        accept_action_step(
            &mut session,
            &options,
            "replace",
            "test.mutation",
            "replace",
        );
        let second = session.command_state_key().unwrap();
        assert_eq!(second.revision, first.revision + 1);
        assert!(second.view.design > first.view.design);
        accept_action_step(&mut session, &options, "q", "test.count_query", "query");
        let third = session.command_state_key().unwrap();
        assert_eq!(third.revision, second.revision + 1);
        let d = session
            .undo_interactive(third)
            .unwrap_err()
            .diagnostic()
            .unwrap();
        assert_eq!(d.code(), codes::ACTION_UNCERTIFIED_SPAN);
        assert!(d.message.contains("source or generation changed"));
        session
            .enable_interactive(SessionHistoryPolicy::new(4, 1_048_576).unwrap())
            .unwrap();
        assert_eq!(
            session.command_state_key().unwrap().revision,
            third.revision
        );
        let ordinary = Flow {
            knobs: toml::Table::new(),
            steps: vec![action_step("ordinary", "test.count_query", "query")],
        };
        session.run_flow(&ordinary, &options, &mut []).unwrap();
        assert_eq!(
            session.command_state_key().unwrap().revision,
            third.revision
        );
        assert_eq!(session.interactive_history().unwrap().records().len(), 3);
    }
    #[test]
    fn action_revision_exhaustion_and_pruned_span_refuse_without_candidate() {
        let (mut session, _catalog, options, dir, _calls) = action_fixture();
        accept_action_step(&mut session, &options, "a", "test.mutation", "commit");
        session.interactive.as_mut().unwrap().revision = u64::MAX;
        let before = session.db().command_revision();
        let d = session
            .undo_interactive(session.command_state_key().unwrap())
            .unwrap_err()
            .diagnostic()
            .unwrap();
        assert_eq!(d.code(), codes::ACTION_REVISION_EXHAUSTED);
        assert!(d.message.contains("before effects"));
        assert_eq!(session.db().command_revision(), before);
        session.interactive.as_mut().unwrap().revision = 1;
        let Err(error) =
            session.plan_action_with_epoch(session.command_state_key().unwrap(), false, u64::MAX)
        else {
            panic!("epoch exhaustion must refuse the preflight")
        };
        let d = error.diagnostic().unwrap();
        assert_eq!(d.code(), codes::ACTION_EPOCH_EXHAUSTED);
        assert!(d.message.contains("one recovery epoch"));
        assert_eq!(session.db().command_revision(), before);
        assert!(session.recovery.candidate.is_none());
        let mut groups = session.db().history().to_vec();
        groups[1].epoch = groups[0].epoch;
        let d =
            super::super::interactive_actions::validate_original_groups(&groups, 0, 1).unwrap_err();
        assert_eq!(d.code(), codes::ACTION_UNCERTIFIED_SPAN);
        assert!(d.message.contains("group epoch differs"));
        session.ctx.db.set_undo_limit(2);
        let before = session.db().command_revision();
        let d = session
            .undo_interactive(session.command_state_key().unwrap())
            .unwrap_err()
            .diagnostic()
            .unwrap();
        assert_eq!(d.code(), codes::ACTION_UNCERTIFIED_SPAN);
        assert!(d.message.contains("pruned"));
        assert_eq!(session.db().command_revision(), before);
        assert_eq!(session.db().history_state().applied, 2);
        assert!(session.recovery.candidate.is_none());
        assert!(
            !dir.path()
                .join("run/checkpoints/session_recovery.r1.sckpt")
                .exists()
        );
    }
    #[test]
    fn exact_stale_error_split_and_fact_consumer_contract() {
        let (mut session, _catalog, options, _dir, calls) = action_fixture();
        let old = session.command_state_key().unwrap();
        accept_action_step(&mut session, &options, "fact", "test.mutation", "query");
        let current = session.command_state_key().unwrap();
        assert_eq!(old.view, current.view);
        let error = session.undo_interactive(old).unwrap_err();
        assert!(matches!(
            error,
            InteractiveAdmissionError::StaleCommandState
        ));
        let d = error.diagnostic().unwrap();
        assert_eq!(d.code(), codes::ACTION_STATE_STALE);
        assert!(d.message.contains("complete view matches"));
        let wrong = sc_view::CommandStateKey {
            view: ViewKey {
                epoch: current.view.epoch + 1,
                ..current.view
            },
            ..old
        };
        assert!(matches!(
            session.undo_interactive(wrong),
            Err(InteractiveAdmissionError::StaleView)
        ));
        session.undo_interactive(current).unwrap();
        let before = calls.load(std::sync::atomic::Ordering::SeqCst);
        let d = session
            .run_interactive(
                session.canonical_command_key().unwrap(),
                action_step("consumer", "test.consumer", "query"),
                &options,
                &mut [],
            )
            .unwrap_err()
            .diagnostic()
            .unwrap();
        assert_eq!(d.code(), codes::FACT_MISSING);
        assert!(d.message.contains("requires fact `constraints`"));
        assert_eq!(d.payload["fact"], "constraints");
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), before);
        assert_eq!(
            session.command_state_key().unwrap().revision,
            current.revision + 1
        );
        session
            .redo_interactive(session.command_state_key().unwrap())
            .unwrap();
        accept_action_step(&mut session, &options, "consumer", "test.consumer", "query");
    }
    #[test]
    fn precise_barriers_mutating_hook_and_python_classification() {
        use super::super::{ActionBarrier, ActionClass};
        for (command, code, reason) in [
            (
                "test.barrier",
                codes::ACTION_NON_UNDOABLE,
                "mutation participant",
            ),
            (
                "test.fact_query",
                codes::ACTION_QUERY_CHANGED_STATE,
                "nominal query changed accepted state",
            ),
        ] {
            let (mut session, _catalog, options, _dir, _calls) = action_fixture();
            accept_action_step(
                &mut session,
                &options,
                "barrier",
                command,
                if command == "test.fact_query" {
                    "commit"
                } else {
                    "query"
                },
            );
            let before = session.db().command_revision();
            let d = session
                .undo_interactive(session.command_state_key().unwrap())
                .unwrap_err()
                .diagnostic()
                .unwrap();
            assert_eq!(d.code(), code);
            assert!(d.message.contains(reason));
            assert_eq!(d.payload["sequence"], 1);
            assert_eq!(session.db().command_revision(), before);
            assert!(session.recovery.candidate.is_none());
        }
        let (mut session, _catalog, options, _dir, _calls) = action_fixture();
        let mut step = action_step("hook", "test.count_query", "query");
        step.pre.push(Hook::Command {
            command: "test.mutation".into(),
            params: serde_json::json!({"action":"commit"})
                .as_object()
                .unwrap()
                .clone(),
        });
        let result = session
            .run_interactive(
                session.canonical_command_key().unwrap(),
                step,
                &options,
                &mut [],
            )
            .unwrap();
        assert_eq!(result.disposition, InteractiveDisposition::Accepted);
        assert_eq!(
            session.interactive_history().unwrap().records()[0].action,
            ActionClass::UndoableMutation
        );
        session
            .undo_interactive(session.command_state_key().unwrap())
            .unwrap();
        assert_eq!(session.db().history_state().applied, 0);
        let defensive = action_step("defensive", "test.count_query", "query");
        assert_eq!(
            super::super::interactive_actions::classify(
                &session.reg,
                &defensive,
                super::super::UndoEvidence::NoGroups,
                true,
                false
            ),
            ActionClass::Barrier(ActionBarrier::QueryChangedState)
        );
        let mut python = action_step("python", "test.count_query", "query");
        python.post.push(Hook::Python {
            python: "pass".into(),
        });
        assert_eq!(
            super::super::interactive_actions::classify(
                &session.reg,
                &python,
                super::super::UndoEvidence::NoGroups,
                true,
                true
            ),
            ActionClass::Barrier(ActionBarrier::PythonHook)
        );
    }
    #[test]
    fn action_publication_refusal_keeps_acceptance_and_old_lease_frozen() {
        let (mut session, catalog, options, _dir, _calls) = action_fixture();
        accept_action_step(&mut session, &options, "a", "test.mutation", "commit");
        accept_action_step(&mut session, &options, "b", "test.mutation", "commit");
        catalog.synchronize();
        let lease = catalog.acquire_latest(crate::view::ClientId(1)).unwrap();
        let held = catalog.get(lease.id, lease.key).unwrap();
        assert_eq!(held.snapshot().design.modules.len(), 6);
        let budget = catalog.budget();
        let reserved = budget.reserve(budget.available_bytes()).unwrap();
        let token = session.command_state_key().unwrap();
        let result = session.undo_interactive(token).unwrap();
        assert_eq!(result.disposition, InteractiveDisposition::Accepted);
        assert_eq!(result.command_state.unwrap().revision, token.revision + 1);
        assert_eq!(
            result.publication,
            SessionViewStatus::Publication(crate::view::PublishOutcome::ResourceExhausted)
        );
        assert_eq!(held.snapshot().design.modules.len(), 6);
        assert_eq!(held.key(), lease.key);
        assert_eq!(*held.snapshot().design.insts.x.get(0), 10);
        assert_eq!(held.snapshot().design.insts.len(), 6);
        assert_eq!(session.db().snapshot().design.modules.len(), 3);
        drop(reserved);
        assert_eq!(
            session.retry_views(),
            SessionViewStatus::Publication(crate::view::PublishOutcome::Queued)
        );
        catalog.synchronize();
        let latest = catalog.acquire_latest(crate::view::ClientId(2)).unwrap();
        assert_eq!(latest.key, session.canonical_command_key().unwrap());
        let latest_view = catalog.get(latest.id, latest.key).unwrap();
        assert_eq!(latest_view.snapshot().design.insts.len(), 3);
        assert_eq!(*latest_view.snapshot().design.insts.x.get(0), 10);
        assert_eq!(
            catalog
                .get(latest.id, latest.key)
                .unwrap()
                .snapshot()
                .design
                .modules
                .len(),
            3
        );
        assert_eq!(held.snapshot().design.modules.len(), 6);
    }
    #[test]
    fn no_group_action_allows_pruned_older_groups_and_admits_candidate_before_effects() {
        let (mut session, _catalog, options, dir, _calls) = action_fixture();
        accept_action_step(&mut session, &options, "a", "test.mutation", "commit");
        accept_action_step(&mut session, &options, "fact", "test.mutation", "query");
        session.ctx.db.set_undo_limit(2);
        let before = session.db().command_revision();
        let token = session.command_state_key().unwrap();
        session.interactive.as_mut().unwrap().policy.record_bytes = 1;
        let refused = session.undo_interactive(token);
        assert!(
            matches!(&refused, Err(InteractiveAdmissionError::RecordCapacity)),
            "{refused:?}"
        );
        assert_eq!(session.db().command_revision(), before);
        assert_eq!(session.command_state_key(), Some(token));
        assert!(session.recovery.candidate.is_none());
        assert_eq!(session.recovery.next, 1);
        assert!(
            !dir.path()
                .join("run/checkpoints/session_recovery.r1.sckpt")
                .exists()
        );
        session.interactive.as_mut().unwrap().policy.record_bytes = 1_048_576;
        let result = session.undo_interactive(token).unwrap();
        assert_eq!(result.disposition, InteractiveDisposition::Accepted);
        assert_eq!(session.db().command_revision(), before);
        assert_eq!(session.db().history_state().applied, 2);
        assert_eq!(
            session
                .interactive_history()
                .unwrap()
                .active_records()
                .map(|r| r.sequence)
                .collect::<Vec<_>>(),
            [1]
        );
    }
    #[test]
    fn ordinary_acquire_preserves_owned_current_and_candidate_then_repeated_reset() {
        let (mut session, _catalog, options, dir, _calls) = action_fixture();
        accept_action_step(&mut session, &options, "a", "test.mutation", "commit");
        session
            .undo_interactive(session.command_state_key().unwrap())
            .unwrap();
        let hash = state_seed(&session.ctx.db, session.accepted_facts().unwrap()).unwrap();
        let path = recovery_path(2).unwrap();
        session
            .store
            .save_recovery_baseline(
                &path,
                hash,
                session.accepted_facts().unwrap(),
                &session.ctx.db,
            )
            .unwrap();
        session.recovery.candidate = Some(Baseline { number: 2, hash });
        session.recovery.next = 3;
        assert!(session.recovery.current.is_some());
        assert!(session.recovery.cleanup.is_none());
        for name in ["ordinary1", "ordinary2"] {
            let flow = Flow {
                knobs: toml::Table::new(),
                steps: vec![action_step(name, "test.count_query", "query")],
            };
            assert!(session.run_flow(&flow, &options, &mut []).unwrap().ok);
        }
        assert!(session.recovery.current.is_none());
        for number in [1, 2] {
            let path = recovery_path(number).unwrap();
            assert!(session.store.owns_recovery_baseline(&path, hash));
        }
        accept_action_step(&mut session, &options, "q", "test.count_query", "query");
        for number in [1, 2] {
            let path = recovery_path(number).unwrap();
            assert!(!session.store.owns_recovery_baseline(&path, hash));
            assert!(
                !dir.path()
                    .join("run/checkpoints")
                    .join(format!("session_recovery.r{number}.sckpt"))
                    .exists()
            );
        }
    }
}

#[cfg(test)]
mod integration_live_tests {
    use super::tests::{readonly_fixture, readonly_step};
    use sc_api::live::{LiveEvent, LiveListener};
    use sc_view::observation::{ObservationBody, ObservationsQuery, ObservedStepState};
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct Collect(Mutex<Vec<LiveEvent>>);
    impl LiveListener for Collect {
        fn live(&self, event: &LiveEvent) {
            self.0.lock().unwrap().push(event.clone());
        }
    }

    #[test]
    fn serialized_command_keeps_live_events_observations_and_final_metrics() {
        let (session, catalog, options, _dir) = readonly_fixture();
        let events = Arc::new(Collect::default());
        let mut session = session.with_live(events.clone());
        let limits = sc_view::limits::Limits::default();
        let identity = session.view_session().unwrap();
        let (writer, reader) = crate::view::telemetry::Telemetry::new(
            identity,
            Arc::clone(&session.reg),
            &limits,
            &catalog.budget(),
        )
        .unwrap();
        session.attach_observations(writer);
        let key = session.canonical_command_key().unwrap();
        let result = session
            .run_interactive(key, readonly_step("observed"), &options, &mut [])
            .unwrap();
        assert_eq!(result.disposition, super::InteractiveDisposition::Accepted);
        assert_eq!(result.metrics.len(), 1);
        assert_eq!(result.metrics[0].name, "integration.value");
        assert_eq!(result.metrics[0].value.to_bits(), 7.0f64.to_bits());
        let live = events.0.lock().unwrap();
        assert_eq!(live.len(), 4, "{live:?}");
        assert!(
            matches!(&live[0], LiveEvent::StepBegin { command, .. } if command == "test.readonly")
        );
        assert!(
            matches!(&live[1], LiveEvent::Phase { path, begin: true, .. } if path == &["integration"])
        );
        assert!(
            matches!(&live[2], LiveEvent::Metric(metric) if metric.name == "integration.value" && metric.value.to_bits() == 7.0f64.to_bits())
        );
        assert!(
            matches!(&live[3], LiveEvent::Phase { path, begin: false, .. } if path == &["integration"])
        );
        let page = reader
            .query(
                &ObservationsQuery {
                    session: identity,
                    after: 0,
                    limit: 100,
                },
                &limits,
                &sc_kernel::Job::default(),
            )
            .unwrap();
        let page: sc_view::observation::ObservationPage =
            serde_json::from_slice(&serde_json::to_vec(&page).unwrap()).unwrap();
        assert_eq!(page.current.state, ObservedStepState::Ok);
        assert_eq!(page.current.key, result.key);
        assert!(page.records.iter().any(|record| matches!(&record.body,
            ObservationBody::DiagnosticPreview { diagnostic } if diagnostic.code == "API0005")));
        assert!(page.records.iter().any(|record| matches!(&record.body,
            ObservationBody::AcceptedDiagnostic { diagnostic, .. } if diagnostic.code == "API0005")));
    }
}

#[cfg(test)]
mod integration_sink_tests {
    use super::tests::{readonly_fixture, readonly_step};
    use crate::sink::Sink;
    use sc_api::diag::Diagnostic;
    use sc_api::event::{Event, Metric};
    use std::sync::{Arc, Mutex};

    struct Delivery {
        id: usize,
        calls: Arc<Mutex<Vec<(usize, &'static str)>>>,
    }
    impl Sink for Delivery {
        fn events(&mut self, events: &[Event]) -> Result<(), Diagnostic> {
            assert_ne!(events, &[]);
            self.calls.lock().unwrap().push((self.id, "events"));
            if self.id == 0 {
                return Err(Diagnostic::new(sc_io::IO0002, "first events"));
            }
            Ok(())
        }
        fn metrics(&mut self, metrics: &[Metric]) -> Result<(), Diagnostic> {
            assert_eq!(metrics.len(), 1);
            assert_eq!(metrics[0].name, "integration.value");
            assert_eq!(metrics[0].value.to_bits(), 7.0f64.to_bits());
            self.calls.lock().unwrap().push((self.id, "metrics"));
            if self.id == 0 {
                return Err(Diagnostic::new(sc_io::IO0002, "first metrics"));
            }
            Ok(())
        }
        fn finish(&mut self) -> Result<(), Diagnostic> {
            self.calls.lock().unwrap().push((self.id, "finish"));
            Ok(())
        }
    }

    #[test]
    fn serialized_command_delivers_every_sink_and_metrics_before_returning_first_error() {
        let (mut session, _catalog, options, _dir) = readonly_fixture();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let mut sinks: Vec<Box<dyn Sink>> = (0..2)
            .map(|id| {
                Box::new(Delivery {
                    id,
                    calls: Arc::clone(&calls),
                }) as Box<dyn Sink>
            })
            .collect();
        let key = session.canonical_command_key().unwrap();
        let result = session
            .run_interactive(key, readonly_step("observed"), &options, &mut sinks)
            .unwrap();
        assert_eq!(result.disposition, super::InteractiveDisposition::Accepted);
        let error = result.sink_error.unwrap();
        assert_eq!(error.code(), sc_io::IO0002);
        assert_eq!(error.message, "first events");
        assert_eq!(
            *calls.lock().unwrap(),
            [
                (0, "events"),
                (0, "metrics"),
                (1, "events"),
                (1, "metrics"),
                (0, "finish"),
                (1, "finish"),
            ]
        );
    }
}
