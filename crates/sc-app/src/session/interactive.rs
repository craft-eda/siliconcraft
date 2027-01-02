//! Persistent checked execution against the Session's accepted live database.

use super::interactive_history::{encode, evidence, normalized_settings};
use super::{
    AcceptedRecord, CheckedExecution, Event, EventBody, FactSet, Flow, Hook, Metric, Registry,
    ReplayDisposition, RunCx, RunOptions, SeqDiag, Session, SessionHistory, SessionHistoryPolicy,
    Sink, Step, StepCx, StoredOrigin, Value, codes, finish_all, out_of, push_late,
};
use super::{ActionKey, ExecutionAccess, StateKey};
use super::{RecordedBuild, ReplayEnvelope, ReplayExecution};
use crate::flow::StepPath;
use crate::prepare::prepare_seeded;
use craft_api::diag::Diagnostic;
use craft_db::checkpoint::{CheckpointHash, state_seed};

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
    source: craft_db::DbSourceIdentity,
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
    StaleState,
    StaleCommandState,
    HistoryCapacity,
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
                "expected logical command revision differs while the state matches",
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

/// Acceptance is independent of sink delivery.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InteractiveDisposition {
    Accepted,
    Rejected,
}

/// Actual checkpoint restore outcome.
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
}

/// What a front end needs to know between two commands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InteractiveState {
    /// The state a next command must be issued against.
    pub key: Option<StateKey>,
    /// The state of undo and redo.
    pub command_state: Option<ActionKey>,
    /// Whether the state can admit a command.
    pub readiness: InteractiveReadiness,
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
    pub key: Option<StateKey>,
    pub command_state: Option<ActionKey>,
    pub sink_error: Option<Diagnostic>,
}

impl Session {
    /// The state keys and the readiness of the accepted database.
    #[must_use]
    pub fn interactive_state(&self) -> InteractiveState {
        let readiness = if self.failed_checkpoint.is_some() || self.accepted.is_none() {
            InteractiveReadiness::InvalidCurrent
        } else if self.interactive.is_none() {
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
        }
    }
    /// Enables an explicit bounded replay lifetime. Re-enabling preserves it.
    /// # Errors
    /// `APP1101` for an unsupported store, `APP1104` without trusted input,
    /// `APP1103` for an invalid bound, `APP1109` if the record vector cannot be reserved or
    /// `APP1111` for a changed lifetime policy.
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
        SessionHistoryPolicy::new(policy.max_accepted_commands)?;
        let mut history = SessionHistory::new(policy)?;
        history.frontier = super::interactive_history::JournalFrontier::capture(&self.ctx.db);
        if let Some(key) = self.canonical_command_key() {
            history.design = key.design;
            history.generation = key.generation;
        }
        self.interactive = Some(history);
        Ok(())
    }

    /// The state of the accepted database, or `None` without one.
    #[must_use]
    pub fn canonical_command_key(&self) -> Option<StateKey> {
        self.accepted.as_ref()?;
        let (generation, epoch, _) = self.ctx.db.command_revision();
        Some(StateKey {
            design: self.design,
            generation,
            epoch: epoch.0,
        })
    }

    #[must_use]
    pub fn interactive_history(&self) -> Option<&SessionHistory> {
        self.interactive.as_ref()
    }

    /// The hash of the accepted input state (for a service Session: the checkpoint it loaded).
    #[must_use]
    pub fn accepted_hash(&self) -> Option<CheckpointHash> {
        self.accepted.as_ref().map(|seed| seed.hash)
    }

    #[must_use]
    #[doc(hidden)]
    pub fn accepted_facts(&self) -> Option<FactSet> {
        self.accepted.as_ref().map(|seed| seed.facts)
    }

    /// Runs one assembled step against the accepted live database. All sinks finish.
    /// # Errors
    /// Stale keys, full history and invalid preparation refuse before execution.
    pub fn run_interactive(
        &mut self,
        expected: StateKey,
        step: Step,
        opts: &RunOptions,
        sinks: &mut [Box<dyn Sink>],
    ) -> Result<InteractiveResult, InteractiveAdmissionError> {
        self.run_interactive_with_access(expected, step, opts, sinks, ExecutionAccess::ReadWrite)
    }

    pub(crate) fn run_interactive_with_access(
        &mut self,
        expected: StateKey,
        step: Step,
        opts: &RunOptions,
        sinks: &mut [Box<dyn Sink>],
        access: ExecutionAccess,
    ) -> Result<InteractiveResult, InteractiveAdmissionError> {
        let mut result = self.interactive_step(expected, step, opts, sinks, access);
        let finished = finish_all(sinks);
        if let Ok(result) = &mut result
            && result.sink_error.is_none()
        {
            result.sink_error = finished.err();
        }
        result
    }

    fn admit_interactive(
        &self,
        expected: StateKey,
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
            return Err(InteractiveAdmissionError::StaleState);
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
        let encoded = encode(&envelope).ok_or_else(|| {
            Diagnostic::new(
                codes::HISTORY_RECORD_ENCODE,
                "the replay record cannot be encoded",
            )
        })?;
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
        expected: StateKey,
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
        let live = self.live_for(&flow, 0);
        self.prepare_analyses(
            &cx,
            &flow.steps[0].command,
            flow.steps[0].path.as_str(),
            &live,
        );
        let checkpoint = self.ctx.db.begin_command_checkpoint();
        let step = &flow.steps[0];
        let scratch = match self.step_scratch(step.path.as_str()) {
            Ok(path) => path,
            Err(d) => {
                checkpoint.accept();
                return Err(d.into());
            }
        };
        let mut execution = self.run_checked_step(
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
            if let Err(e) = self.accept_interactive(&entry, reservation, step) {
                self.end_step();
                return Err(e.into());
            }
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
            after_design: self.design,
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
        history.design = self.design;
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
        let mut out = out_of(
            step,
            execution.diags,
            execution.metrics,
            execution.backends,
            execution.failed,
            execution.output,
        );
        self.add_rows(&mut out.events, step.path.as_str());
        let diagnostics = out
            .events
            .iter()
            .filter_map(|event| match &event.body {
                EventBody::Diagnostic { diagnostic, .. } => Some((**diagnostic).clone()),
                _ => None,
            })
            .collect();
        let mut sink_error = None;
        crate::sink::offer_rtl(&self.ctx.db, &out.events, sinks);
        for sink in sinks {
            for result in [sink.events(&out.events), sink.metrics(&out.metrics)] {
                if let Err(d) = result
                    && sink_error.is_none()
                {
                    sink_error = Some(d);
                }
            }
        }
        self.end_step();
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
            sink_error,
        }
    }

    pub(super) fn reject_interactive(
        &mut self,
        mut checkpoint: craft_db::CommandCheckpoint,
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
                        push_late(diags, d, path);
                    }
                }
                self.source_changed();
                InteractiveRecovery::Restored
            }
            Err(error) => {
                self.accepted = None;
                let diagnostic = Diagnostic::new(codes::COMMAND_RECOVERY, error.to_string());
                push_late(diags, diagnostic, path);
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
#[path = "interactive_tests.rs"]
mod interactive_tests;
