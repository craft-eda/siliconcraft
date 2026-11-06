//! One persistent Session worker and bounded terminal delivery slots.
use crate::{
    Registry,
    flow::{Step, StepPath},
    prepare::RunOptions,
    session::{
        CancelHandle, ExecutionAccess, InteractiveAdmissionError, InteractiveDisposition,
        InteractiveRecovery, Session,
    },
    view::{
        ClientId, ViewReservation, commands,
        server::{Output, wire::CommandBuffer},
    },
};
use sc_api::{command::CommandKind, diag::Diagnostic};
use sc_view::{
    RequestId, Validate,
    error::{ErrorKind, ViewError},
    response::{
        CancelCommandState, Capabilities, CommandOutcome, CommandRecovery, CommandReport,
        CommandReportAvailability, CommandResponse, SessionActivity, SessionMode, SessionStatus,
    },
};
use serde::Deserialize;
use serde_json::value::RawValue;
use std::{
    sync::{Arc, Condvar, Mutex, MutexGuard},
    thread::{self, JoinHandle},
};

fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
pub(crate) const ACTION_STALE_MESSAGE: &str =
    "logical command revision differs from current Session";
fn error(kind: ErrorKind, message: &str) -> ViewError {
    ViewError::new(kind, message)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CommandTicket {
    sequence: u64,
    client: ClientId,
    request: RequestId,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum WorkKind {
    Command,
    Undo,
    Redo,
}
struct Work {
    kind: WorkKind,
    raw: Vec<u8>,
    _input: ViewReservation,
    output: CommandBuffer,
}
struct Slot {
    ticket: Option<CommandTicket>,
    work: Option<Work>,
    output: Option<Output>,
    detached: bool,
    cancellable: bool,
    action: bool,
}
struct State {
    status: SessionStatus,
    slots: Vec<Slot>,
    active: Option<usize>,
    next: u64,
    closed: bool,
}
struct Shared {
    state: Mutex<State>,
    changed: Condvar,
    cancel: CancelHandle,
    registry: Arc<Registry>,
    descriptions: commands::PreparedRegistry,
    limits: sc_view::limits::Limits,
    _credit: ViewReservation,
    observations: Option<crate::view::telemetry::TelemetryReader>,
}

/// Nonblocking control of the single Session owner. Status never borrows the engine.
#[derive(Clone)]
pub struct WriterHandle {
    shared: Arc<Shared>,
}
/// Explicit background owner. Join after stopping socket admission.
pub struct CommandSession {
    handle: WriterHandle,
    thread: Option<JoinHandle<()>>,
}

impl CommandSession {
    pub(crate) fn start(
        session: Session,
        registry: Arc<Registry>,
        options: RunOptions,
        mode: SessionMode,
        limits: &sc_view::limits::Limits,
        cancel_requests: usize,
        budget: &crate::view::ViewBudget,
    ) -> Result<Self, ViewError> {
        Self::start_at_boundary(
            session,
            registry,
            options,
            mode,
            limits,
            cancel_requests,
            budget,
            || {},
        )
    }
    #[allow(
        clippy::too_many_arguments,
        reason = "explicit owner policy plus a worker startup boundary"
    )]
    fn start_at_boundary(
        mut session: Session,
        registry: Arc<Registry>,
        options: RunOptions,
        mode: SessionMode,
        limits: &sc_view::limits::Limits,
        cancel_requests: usize,
        budget: &crate::view::ViewBudget,
        boundary: impl FnOnce() + Send + 'static,
    ) -> Result<Self, ViewError> {
        let slots = limits
            .connections
            .checked_mul(limits.requests_per_client)
            .and_then(|n| usize::try_from(n).ok())
            .ok_or_else(|| error(ErrorKind::ResourceExhausted, "command slot count overflow"))?;
        let bytes = fixed_delivery_bytes(slots)?;
        let credit = budget.reserve(bytes)?;
        let mut storage = Vec::new();
        storage
            .try_reserve_exact(slots)
            .map_err(|_| error(ErrorKind::ResourceExhausted, "cannot reserve command slots"))?;
        storage.resize_with(slots, || Slot {
            ticket: None,
            work: None,
            output: None,
            detached: false,
            cancellable: false,
            action: false,
        });
        let cancel = CancelHandle::default();
        session = session.with_cancel(cancel.clone());
        let observed = session.interactive_state();
        let identity = session.view_session().ok_or_else(|| {
            error(
                ErrorKind::Unavailable,
                "command Session has no publication identity",
            )
        })?;
        let descriptions =
            commands::PreparedRegistry::new(&registry, identity, limits, cancel_requests, budget)?;
        let (observations, reader) = crate::view::telemetry::Telemetry::new(
            identity,
            Arc::clone(&registry),
            limits,
            budget,
        )?;
        session.attach_observations(observations);
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                status: SessionStatus {
                    session: identity,
                    key: observed.key,
                    command_state: observed.command_state,
                    mode,
                    activity: SessionActivity::Idle,
                    readiness: commands::readiness(observed.readiness),
                    publication: commands::publication(&observed.publication),
                    capabilities: Capabilities {
                        observations: true,
                        registry_discovery: true,
                        registry_query: true,
                        registry_mutation: mode == SessionMode::Live,
                        cancel_command: true,
                        undo: mode == SessionMode::Live && observed.command_state.is_some(),
                        redo: mode == SessionMode::Live && observed.command_state.is_some(),
                        history: true,
                    },
                },
                slots: storage,
                active: None,
                next: 1,
                closed: false,
            }),
            changed: Condvar::new(),
            cancel,
            registry,
            descriptions,
            limits: limits.clone(),
            _credit: credit,
            observations: Some(reader),
        });
        let worker = Arc::clone(&shared);
        let thread = thread::Builder::new()
            .name("session-command".into())
            .spawn(move || {
                boundary();
                run(&worker, &mut session, &options);
            })
            .map_err(|_| error(ErrorKind::Unavailable, "cannot start command worker"))?;
        Ok(Self {
            handle: WriterHandle { shared },
            thread: Some(thread),
        })
    }
    #[must_use]
    pub fn handle(&self) -> WriterHandle {
        self.handle.clone()
    }
    pub fn shutdown(&self) {
        self.handle.shutdown();
    }
    /// Wait for cooperative engine completion and release its store.
    /// # Errors
    /// Reports worker failure without claiming rollback.
    pub fn join(mut self) -> Result<(), ViewError> {
        self.shutdown();
        if self
            .thread
            .take()
            .is_some_and(|thread| thread.join().is_err())
        {
            return Err(error(ErrorKind::Internal, "command worker failed"));
        }
        Ok(())
    }
}
impl Drop for CommandSession {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BorrowedCommand<'a> {
    expected: sc_view::ViewKey,
    registry_id: std::borrow::Cow<'a, str>,
    #[serde(borrow)]
    params: &'a RawValue,
    #[serde(borrow)]
    knob_overrides: &'a RawValue,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BorrowedAction {
    expected: sc_view::CommandStateKey,
}
impl WriterHandle {
    pub(crate) fn observations(&self) -> Option<crate::view::telemetry::TelemetryReader> {
        self.shared.observations.clone()
    }
    #[must_use]
    pub fn status(&self) -> SessionStatus {
        lock(&self.shared.state).status
    }
    pub(crate) fn registry(&self) -> &Registry {
        &self.shared.registry
    }
    pub(crate) fn description(&self, id: &str) -> Result<&RawValue, ViewError> {
        self.shared.descriptions.get(id)
    }
    pub(crate) fn try_command(
        &self,
        client: ClientId,
        request: RequestId,
        raw: Vec<u8>,
        input: ViewReservation,
        output: CommandBuffer,
    ) -> Result<CommandTicket, ViewError> {
        self.try_work(client, request, raw, input, output, false)
    }
    pub(crate) fn try_action(
        &self,
        client: ClientId,
        request: RequestId,
        raw: Vec<u8>,
        input: ViewReservation,
        output: CommandBuffer,
    ) -> Result<CommandTicket, ViewError> {
        self.try_work(client, request, raw, input, output, true)
    }
    #[allow(
        clippy::too_many_arguments,
        clippy::too_many_lines,
        reason = "one admission transfers raw input and prepaid terminal owners atomically"
    )]
    fn try_work(
        &self,
        client: ClientId,
        request: RequestId,
        raw: Vec<u8>,
        input: ViewReservation,
        output: CommandBuffer,
        action: bool,
    ) -> Result<CommandTicket, ViewError> {
        let sc_view::rpc::Incoming::Request(envelope) =
            sc_view::rpc::decode(&raw, request.0, &self.shared.limits)
                .map_err(|failure| failure.error)?
        else {
            return Err(error(
                ErrorKind::InvalidRequest,
                "writer notifications unsupported",
            ));
        };
        let (kind, expected, revision, meta) = if action {
            let kind = match envelope.method.as_ref() {
                "undo" => WorkKind::Undo,
                "redo" => WorkKind::Redo,
                _ => {
                    return Err(error(
                        ErrorKind::InvalidRequest,
                        "writer action requires undo or redo",
                    ));
                }
            };
            let action: BorrowedAction =
                serde_json::from_str(envelope.params.map_or("{}", RawValue::get))
                    .map_err(|_| error(ErrorKind::InvalidParams, "invalid action fields"))?;
            (
                kind,
                action.expected.view,
                Some(action.expected.revision),
                None,
            )
        } else {
            if envelope.method != "command_request" {
                return Err(error(
                    ErrorKind::InvalidRequest,
                    "writer admission requires command_request",
                ));
            }
            let command: BorrowedCommand<'_> =
                serde_json::from_str(envelope.params.map_or("{}", RawValue::get))
                    .map_err(|_| error(ErrorKind::InvalidParams, "invalid command fields"))?;
            if command.registry_id.is_empty()
                || command.registry_id.len() as u64 > self.shared.limits.string_bytes.min(4096)
            {
                return Err(error(
                    ErrorKind::InvalidParams,
                    "registry_id exceeds its nonempty string bound",
                ));
            }
            if !command.knob_overrides.get().starts_with('{') {
                return Err(error(
                    ErrorKind::InvalidParams,
                    "knob_overrides must be an object",
                ));
            }
            let _ = (command.params, command.knob_overrides);
            let meta = self
                .shared
                .registry
                .command(&command.registry_id)
                .map(sc_api::command::ErasedCommand::meta);
            (WorkKind::Command, command.expected, None, meta)
        };
        let mut state = lock(&self.shared.state);
        if state.closed {
            return Err(error(
                ErrorKind::Unavailable,
                "command owner is shutting down",
            ));
        }
        if action && state.status.mode != SessionMode::Live {
            return Err(error(ErrorKind::ReadOnly, "session is read-only"));
        }
        if action && state.active.is_some() {
            return Err(error(ErrorKind::Busy, "a command is already active"));
        }
        if state.status.key != Some(expected) {
            return Err(error(
                ErrorKind::StaleView,
                "command key does not match current Session",
            ));
        }
        if let Some(revision) = revision {
            if state.status.command_state.is_none() {
                return Err(error(
                    ErrorKind::Unavailable,
                    "action authority unavailable",
                ));
            }
            if state
                .status
                .command_state
                .is_some_and(|current| current.revision != revision)
            {
                return Err(error(ErrorKind::StaleCommandState, ACTION_STALE_MESSAGE));
            }
        }
        if state.status.mode == SessionMode::CheckpointReadOnly
            && meta
                .as_ref()
                .is_some_and(|meta| meta.kind == CommandKind::Mutation)
        {
            return Err(error(
                ErrorKind::ReadOnly,
                "checkpoint commands require Query classification",
            ));
        }
        if state.active.is_some() {
            return Err(error(ErrorKind::Busy, "a command is already active"));
        }
        let slot = state
            .slots
            .iter()
            .position(|slot| slot.ticket.is_none())
            .ok_or_else(|| {
                error(
                    ErrorKind::ResourceExhausted,
                    "command delivery slots exhausted",
                )
            })?;
        let sequence = state.next;
        state.next = sequence
            .checked_add(1)
            .ok_or_else(|| error(ErrorKind::Unavailable, "command ticket identity exhausted"))?;
        let ticket = CommandTicket {
            sequence,
            client,
            request,
        };
        let cancellable = meta.is_some_and(|meta| meta.cancellable);
        drop(envelope);
        state.slots[slot] = Slot {
            ticket: Some(ticket),
            work: Some(Work {
                kind,
                raw,
                _input: input,
                output,
            }),
            output: None,
            detached: false,
            cancellable,
            action,
        };
        state.active = Some(slot);
        state.status.activity = SessionActivity::Busy;
        self.shared.cancel.clear();
        self.shared.changed.notify_one();
        Ok(ticket)
    }
    pub(crate) fn poll(&self, ticket: CommandTicket) -> Option<Output> {
        let mut state = lock(&self.shared.state);
        let slot = state
            .slots
            .iter_mut()
            .find(|slot| slot.ticket == Some(ticket))?;
        let output = slot.output.take()?;
        slot.ticket = None;
        Some(output)
    }
    pub(crate) fn cancel(&self, client: ClientId, request: RequestId) -> CancelCommandState {
        let mut state = lock(&self.shared.state);
        let Some(index) = state.slots.iter().position(|slot| {
            slot.ticket
                .is_some_and(|ticket| ticket.client == client && ticket.request == request)
        }) else {
            return CancelCommandState::NotFound;
        };
        if state.slots[index].output.is_some() {
            return CancelCommandState::AlreadyCompleted;
        }
        if !state.slots[index].cancellable {
            return CancelCommandState::NotCancellable;
        }
        self.shared.cancel.request();
        // The worker observes the request at its shared execution boundary.
        state.slots[index].cancellable = false;
        CancelCommandState::Requested
    }
    pub(crate) fn detach(&self, client: ClientId) {
        let mut state = lock(&self.shared.state);
        for index in 0..state.slots.len() {
            if !state.slots[index]
                .ticket
                .is_some_and(|ticket| ticket.client == client)
            {
                continue;
            }
            if state.active == Some(index) && state.slots[index].work.is_none() {
                state.slots[index].detached = true;
                if !state.slots[index].action {
                    self.shared.cancel.request();
                }
            } else {
                state.slots[index].work = None;
                state.slots[index].output = None;
                state.slots[index].ticket = None;
                if state.active == Some(index) {
                    state.active = None;
                    state.status.activity = SessionActivity::Idle;
                }
            }
        }
    }
    fn shutdown(&self) {
        let mut state = lock(&self.shared.state);
        state.closed = true;
        self.shared.cancel.request();
        for slot in &mut state.slots {
            slot.detached = true;
            slot.output = None;
            if slot.work.take().is_some() {
                slot.ticket = None;
            }
        }
        self.shared.changed.notify_one();
    }
}

fn fixed_delivery_bytes(slots: usize) -> Result<usize, ViewError> {
    slots
        .checked_mul(std::mem::size_of::<Slot>())
        .and_then(|n| {
            n.checked_add(
                std::mem::size_of::<Shared>()
                    + std::mem::size_of::<CommandSession>()
                    + 2 * std::mem::size_of::<usize>()
                    + commands::ENCODING_SCRATCH_BYTES,
            )
        })
        .and_then(|n| n.checked_add(crate::view::command_synchronization_bytes()?))
        .ok_or_else(|| error(ErrorKind::ResourceExhausted, "command bookkeeping overflow"))
}

fn run(shared: &Shared, session: &mut Session, options: &RunOptions) {
    'worker: loop {
        let (index, work, sequence, mode) = {
            let mut state = lock(&shared.state);
            loop {
                if state.closed {
                    break 'worker;
                }
                if let Some(index) = state.active {
                    let sequence = state.slots[index]
                        .ticket
                        .map_or(0, |ticket| ticket.sequence);
                    if let Some(work) = state.slots[index].work.take() {
                        break (index, work, sequence, state.status.mode);
                    }
                }
                state = shared
                    .changed
                    .wait(state)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
            }
        };
        let Work {
            kind,
            raw,
            _input: input_credit,
            output,
        } = work;
        let response = execute(shared, session, options, &raw, sequence, mode, kind);
        drop(raw);
        drop(input_credit);
        let output = match response {
            Ok(response) => output.encode(response),
            Err(error) => output.encode_error(&error),
        };
        let observation = session.interactive_state();
        let mut state = lock(&shared.state);
        state.status.key = observation.key;
        state.status.command_state = observation.command_state;
        state.status.capabilities.undo =
            state.status.mode == SessionMode::Live && observation.command_state.is_some();
        state.status.capabilities.redo = state.status.capabilities.undo;
        state.status.readiness = commands::readiness(observation.readiness);
        state.status.publication = commands::publication(&observation.publication);
        state.status.activity = SessionActivity::Idle;
        state.active = None;
        if state.slots[index].detached || state.closed {
            state.slots[index].ticket = None;
        } else {
            state.slots[index].output = Some(output);
        }
    }
    session.end_views();
    let observation = session.interactive_state();
    let mut state = lock(&shared.state);
    state.status.key = observation.key;
    state.status.command_state = observation.command_state;
    state.status.readiness = commands::readiness(observation.readiness);
    state.status.publication = commands::publication(&observation.publication);
    state.status.activity = SessionActivity::Idle;
    state.status.capabilities = Capabilities {
        observations: true,
        registry_discovery: false,
        registry_query: false,
        registry_mutation: false,
        cancel_command: false,
        undo: false,
        redo: false,
        history: false,
    };
}
fn execute(
    shared: &Shared,
    session: &mut Session,
    options: &RunOptions,
    raw: &[u8],
    sequence: u64,
    mode: SessionMode,
    kind: WorkKind,
) -> Result<CommandResponse, ViewError> {
    if kind != WorkKind::Command {
        return execute_action(session, raw, mode, kind);
    }
    let mut outcome = CommandOutcome::Rejected;
    let mut recovery = CommandRecovery::NotNeeded;
    let result = (|| {
        let envelope: serde_json::Value = serde_json::from_slice(raw)
            .map_err(|error| Diagnostic::new(sc_api::diag::API0001, error.to_string()))?;
        let request: sc_view::request::CommandRequest =
            serde_json::from_value(envelope["params"].clone())
                .map_err(|error| Diagnostic::new(sc_api::diag::API0001, error.to_string()))?;
        request
            .validate(&shared.limits)
            .map_err(|error| crate::view::service_diagnostic(&error))?;
        let mut opts = options.clone();
        for (name, value) in request.knob_overrides {
            opts.set.push((name, wire_knob(value)?));
        }
        let step = Step {
            path: StepPath::parse(&format!("session_command.c{sequence}"))?,
            command: request.registry_id,
            params: request.params,
            knobs: toml::Table::new(),
            input: None,
            enabled: true,
            pre: Vec::new(),
            post: Vec::new(),
        };
        let access = if mode == SessionMode::Live {
            ExecutionAccess::ReadWrite
        } else {
            ExecutionAccess::DesignReadOnly
        };
        let result =
            session.run_interactive_with_access(request.expected, step, &opts, &mut [], access);
        match result {
            Ok(mut result) => {
                outcome = match result.disposition {
                    InteractiveDisposition::Accepted => CommandOutcome::Accepted,
                    InteractiveDisposition::Rejected => CommandOutcome::Rejected,
                };
                recovery = match result.recovery {
                    InteractiveRecovery::NotNeeded => CommandRecovery::NotNeeded,
                    InteractiveRecovery::Restored => CommandRecovery::Restored,
                    InteractiveRecovery::Failed => CommandRecovery::Failed,
                };
                if let Some(error) = result.sink_error {
                    result.diagnostics.push(error);
                }
                Ok(CommandReport {
                    output: result.output.unwrap_or(serde_json::Value::Null),
                    diagnostics: result.diagnostics,
                    metrics: result.metrics,
                })
            }
            Err(InteractiveAdmissionError::Diagnostic(error)) => Err(*error),
            Err(error) => Err(crate::view::service_diagnostic(&ViewError::new(
                match error {
                    InteractiveAdmissionError::StaleView => ErrorKind::StaleView,
                    InteractiveAdmissionError::StaleCommandState => ErrorKind::StaleCommandState,
                    _ => ErrorKind::ResourceExhausted,
                },
                "interactive command admission refused",
            ))),
        }
    })();
    let state = session.interactive_state();
    Ok(CommandResponse {
        key: state.key,
        command_state: state.command_state,
        outcome,
        recovery,
        readiness: commands::readiness(state.readiness),
        publication: commands::publication(&state.publication),
        report: CommandReportAvailability::Available {
            data: result.unwrap_or_else(|error| CommandReport {
                output: serde_json::Value::Null,
                diagnostics: vec![error],
                metrics: Vec::new(),
            }),
        },
    })
}
fn check_action_authority(
    current: Option<sc_view::CommandStateKey>,
    expected: sc_view::CommandStateKey,
) -> Result<(), ViewError> {
    let current =
        current.ok_or_else(|| error(ErrorKind::Unavailable, "action authority unavailable"))?;
    if current.view != expected.view {
        return Err(error(
            ErrorKind::StaleView,
            "action view differs from current Session",
        ));
    }
    if current.revision != expected.revision {
        return Err(error(ErrorKind::StaleCommandState, ACTION_STALE_MESSAGE));
    }
    Ok(())
}
fn execute_action(
    session: &mut Session,
    raw: &[u8],
    mode: SessionMode,
    kind: WorkKind,
) -> Result<CommandResponse, ViewError> {
    // RPC admission checked these immutable outer fields; execution projects fixed strict params.
    #[derive(Deserialize)]
    struct ActionEnvelope {
        params: BorrowedAction,
    }
    if mode != SessionMode::Live {
        return Err(error(ErrorKind::ReadOnly, "session is read-only"));
    }
    let action = serde_json::from_slice::<ActionEnvelope>(raw)
        .map_err(|_| error(ErrorKind::InvalidParams, "invalid action fields"))?
        .params;
    check_action_authority(session.command_state_key(), action.expected)?;
    let result = if kind == WorkKind::Undo {
        session.undo_interactive(action.expected)
    } else {
        session.redo_interactive(action.expected)
    };
    let (outcome, recovery, report) = match result {
        Ok(result) => (
            match result.disposition {
                InteractiveDisposition::Accepted => CommandOutcome::Accepted,
                InteractiveDisposition::Rejected => CommandOutcome::Rejected,
            },
            match result.recovery {
                InteractiveRecovery::NotNeeded => CommandRecovery::NotNeeded,
                InteractiveRecovery::Restored => CommandRecovery::Restored,
                InteractiveRecovery::Failed => CommandRecovery::Failed,
            },
            CommandReport {
                output: serde_json::Value::Null,
                diagnostics: result.diagnostics,
                metrics: result.metrics,
            },
        ),
        Err(InteractiveAdmissionError::StaleView) => {
            return Err(error(
                ErrorKind::StaleView,
                "action view differs from current Session",
            ));
        }
        Err(InteractiveAdmissionError::StaleCommandState) => {
            return Err(error(ErrorKind::StaleCommandState, ACTION_STALE_MESSAGE));
        }
        Err(InteractiveAdmissionError::Diagnostic(diagnostic)) => (
            CommandOutcome::Rejected,
            CommandRecovery::NotNeeded,
            CommandReport {
                output: serde_json::Value::Null,
                diagnostics: vec![*diagnostic],
                metrics: Vec::new(),
            },
        ),
        Err(
            InteractiveAdmissionError::HistoryCapacity | InteractiveAdmissionError::RecordCapacity,
        ) => {
            return Err(error(
                ErrorKind::ResourceExhausted,
                "action retained backing exceeds policy",
            ));
        }
    };
    let state = session.interactive_state();
    Ok(CommandResponse {
        key: state.key,
        command_state: state.command_state,
        outcome,
        recovery,
        readiness: commands::readiness(state.readiness),
        publication: commands::publication(&state.publication),
        report: CommandReportAvailability::Available { data: report },
    })
}
fn wire_knob(value: serde_json::Value) -> Result<sc_api::knob::KnobValue, Diagnostic> {
    use sc_api::knob::KnobValue;
    Ok(match value {
        serde_json::Value::Bool(value) => KnobValue::Bool(value),
        serde_json::Value::Number(value) => {
            if let Some(value) = value.as_i64() {
                KnobValue::Int(value)
            } else {
                KnobValue::Float(value.as_f64().ok_or_else(|| {
                    Diagnostic::new(sc_api::diag::API0001, "knob number is not representable")
                })?)
            }
        }
        serde_json::Value::String(value) => KnobValue::Str(value),
        serde_json::Value::Object(value) => KnobValue::Map(
            value
                .into_iter()
                .map(|(key, value)| {
                    value
                        .as_str()
                        .map(|value| (key, value.to_owned()))
                        .ok_or_else(|| {
                            Diagnostic::new(
                                sc_api::diag::API0001,
                                "knob map values must be strings",
                            )
                        })
                })
                .collect::<Result<_, _>>()?,
        ),
        _ => {
            return Err(Diagnostic::new(
                sc_api::diag::API0001,
                "knob value must be a boolean, number, string or map",
            ));
        }
    })
}

#[cfg(test)]
mod layout_tests {
    use super::*;
    use sc_view::response::{PublicationStatus, Readiness};
    struct NeverRun(Arc<std::sync::atomic::AtomicUsize>);
    #[derive(serde::Deserialize, schemars::JsonSchema)]
    struct NoParams {}
    impl sc_api::command::Command<sc_kernel::Ctx> for NeverRun {
        type Params = NoParams;
        type Output = ();
        fn meta(&self) -> sc_api::command::CommandMeta {
            sc_api::command::CommandMeta::new(
                "test.never",
                "Count unexpected pending execution.",
                CommandKind::Mutation,
                sc_api::command::Stability::Experimental,
                &[],
                &[],
            )
            .with_undoable(true)
            .with_stub_help()
        }
        fn run(&self, _: &mut sc_kernel::Ctx, _: NoParams) -> Result<(), Diagnostic> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Ok(())
        }
    }
    #[test]
    #[allow(
        clippy::disallowed_methods,
        reason = "controlled service test deadlines"
    )]
    #[allow(
        clippy::too_many_lines,
        reason = "one gated lifecycle fixture proves admission, peer rejection and complete pending ownership release"
    )]
    fn pending_disconnect_executes_nothing_refunds_credit_and_peer_failure_admits_nothing() {
        use sc_api::command::Registry as _;
        use std::io::{Read, Write};
        let build = crate::BuildId::from_parts("0.0.0", Some("abc"), false);
        let executed = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let registry = Arc::new(
            Registry::standard_with_extra(&build, |registry| {
                registry.add(Box::new(NeverRun(Arc::clone(&executed))));
            })
            .unwrap(),
        );
        let limits = sc_view::limits::Limits::default();
        let (catalog, publisher) = crate::view::ViewCatalog::new_with_metadata(
            &limits,
            crate::view::ViewConfig {
                handoff_slots: 2,
                anchors: 2,
                poll_interval: std::time::Duration::from_millis(1),
            },
            Arc::new(crate::view::SystemClock::default()),
            crate::view::metadata::FrozenMetadataPolicy::from_limits(&limits, 100_000).unwrap(),
            None,
        )
        .unwrap();
        let catalog = Arc::new(catalog);
        let options = RunOptions {
            from: None,
            to: None,
            set: Vec::new(),
            hermetic: false,
            python: false,
            build: build.clone(),
            workers: sc_worker::Workers::default(),
        };
        let mut session = Session::new(Arc::clone(&registry), build, &options.workers)
            .unwrap()
            .with_views(publisher)
            .unwrap();
        session
            .enable_interactive(crate::session::SessionHistoryPolicy::new(2, 1_048_576).unwrap())
            .unwrap();
        let identity = session.view_session().unwrap();
        let key = session.canonical_command_key().unwrap();
        let budget = catalog.budget();
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let held_gate = Arc::clone(&gate);
        let owner = CommandSession::start_at_boundary(
            session,
            registry,
            options,
            SessionMode::Live,
            &limits,
            1,
            &budget,
            move || {
                let mut open = lock(&held_gate.0);
                while !*open {
                    open = held_gate.1.wait(open).unwrap();
                }
            },
        )
        .unwrap();
        let handle = owner.handle();
        let server = crate::view::server::ReadOnlyServer::with_commands(
            catalog,
            identity,
            limits.clone(),
            crate::view::server::ServerConfig {
                poll_interval: std::time::Duration::from_millis(1),
                cancel_requests: 1,
            },
            None,
            Some(handle.clone()),
        )
        .unwrap();
        let before = budget.available_bytes();
        let (_client, rejected) = std::os::unix::net::UnixStream::pair().unwrap();
        let failure = server
            .attach_with_peer_check(rejected, |_| {
                Err(error(ErrorKind::Unavailable, "injected credential failure"))
            })
            .unwrap_err();
        assert_eq!(failure.kind, ErrorKind::Unavailable);
        assert_eq!(failure.message, "injected credential failure");
        assert_eq!(budget.available_bytes(), before);
        assert!(
            lock(&handle.shared.state)
                .slots
                .iter()
                .all(|slot| slot.ticket.is_none())
        );
        let (mut client, socket) = std::os::unix::net::UnixStream::pair().unwrap();
        client
            .set_read_timeout(Some(std::time::Duration::from_secs(60)))
            .unwrap();
        server.attach(socket).unwrap();
        let send = |client: &mut std::os::unix::net::UnixStream,
                    id: u64,
                    method: &str,
                    params: serde_json::Value| {
            let payload = serde_json::to_vec(&serde_json::json!({"jsonrpc":"2.0","id":id.to_string(),"method":method,"params":params})).unwrap();
            client
                .write_all(
                    &sc_view::frame::encode_frame(
                        &sc_view::frame::Frame {
                            kind: sc_view::frame::FrameKind::Json,
                            request_id: id,
                            payload,
                        },
                        &limits,
                    )
                    .unwrap(),
                )
                .unwrap();
        };
        let receive = |client: &mut std::os::unix::net::UnixStream| {
            let mut header = [0; sc_view::frame::HEADER_BYTES];
            client.read_exact(&mut header).unwrap();
            let header = sc_view::frame::FrameHeader::decode(&header, &limits).unwrap();
            let mut payload = vec![0; header.payload_bytes];
            client.read_exact(&mut payload).unwrap();
            serde_json::from_slice::<serde_json::Value>(&payload).unwrap()
        };
        send(
            &mut client,
            1,
            "hello",
            serde_json::json!({"version":{"major":1,"minor":10}}),
        );
        assert!(receive(&mut client).get("result").is_some());
        let connected = budget.available_bytes();
        send(
            &mut client,
            2,
            "command_request",
            serde_json::json!({"expected":key,"registry_id":"test.never","params":{},"knob_overrides":{}}),
        );
        send(&mut client, 3, "session_status", serde_json::json!({}));
        let busy = receive(&mut client);
        assert_eq!(busy["result"]["activity"], "busy");
        assert_eq!(busy["result"]["capabilities"]["history"], true);
        assert_eq!(busy["result"]["capabilities"]["undo"], true);
        assert!(
            lock(&handle.shared.state)
                .slots
                .iter()
                .any(|slot| slot.work.is_some())
        );
        assert!(
            connected - budget.available_bytes() >= usize::try_from(limits.json_bytes).unwrap()
        );
        client.shutdown(std::net::Shutdown::Both).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while handle.status().activity == SessionActivity::Busy {
            assert!(std::time::Instant::now() < deadline);
            thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(
            lock(&handle.shared.state)
                .slots
                .iter()
                .all(|slot| slot.ticket.is_none() && slot.work.is_none() && slot.output.is_none())
        );
        assert!(budget.available_bytes() >= connected);
        server.join().unwrap();
        owner.shutdown();
        *lock(&gate.0) = true;
        gate.1.notify_one();
        owner.join().unwrap();
        assert_eq!(executed.load(std::sync::atomic::Ordering::Relaxed), 0);
    }
    #[test]
    fn fixed_delivery_slots_measure_actual_layouts() {
        let slots = 8_usize.checked_mul(8).unwrap();
        let fixed = slots * std::mem::size_of::<Slot>()
            + std::mem::size_of::<Shared>()
            + std::mem::size_of::<CommandSession>()
            + 2 * std::mem::size_of::<usize>()
            + commands::ENCODING_SCRATCH_BYTES
            + crate::view::command_synchronization_bytes().unwrap();
        eprintln!(
            "command ticket={}, slot={}, work={}, shared={}, slots={slots}, fixed={fixed}",
            std::mem::size_of::<CommandTicket>(),
            std::mem::size_of::<Slot>(),
            std::mem::size_of::<Work>(),
            std::mem::size_of::<Shared>()
        );
        assert!(std::mem::size_of::<CommandTicket>() >= 24);
        assert_eq!(slots, 64);
        assert_eq!(fixed_delivery_bytes(slots).unwrap(), fixed);
        let limits = sc_view::limits::Limits::default();
        let (catalog, _) = crate::view::ViewCatalog::new(
            &limits,
            crate::view::ViewConfig {
                handoff_slots: 2,
                anchors: 2,
                poll_interval: std::time::Duration::from_millis(1),
            },
            Arc::new(crate::view::SystemClock::default()),
        )
        .unwrap();
        let budget = catalog.budget();
        let hold = budget.reserve(budget.available_bytes() - fixed).unwrap();
        let exact = budget
            .reserve(fixed_delivery_bytes(slots).unwrap())
            .unwrap();
        assert_eq!(budget.available_bytes(), 0);
        drop(exact);
        let one = budget.reserve(1).unwrap();
        let refused = budget
            .reserve(fixed_delivery_bytes(slots).unwrap())
            .err()
            .unwrap();
        assert_eq!(refused.kind, ErrorKind::ResourceExhausted);
        assert_eq!(refused.message, "view byte budget exhausted");
        drop(one);
        drop(hold);
    }
    #[test]
    fn writer_handle_retains_descriptors_after_worker_join_and_reports_ended() {
        let build = crate::BuildId::from_parts("0.0.0", Some("abc"), false);
        let registry = Arc::new(Registry::standard(&build).unwrap());
        let limits = sc_view::limits::Limits::default();
        let (catalog, publisher) = crate::view::ViewCatalog::new_with_metadata(
            &limits,
            crate::view::ViewConfig {
                handoff_slots: 2,
                anchors: 2,
                poll_interval: std::time::Duration::from_millis(1),
            },
            Arc::new(crate::view::SystemClock::default()),
            crate::view::metadata::FrozenMetadataPolicy::from_limits(&limits, 100_000).unwrap(),
            None,
        )
        .unwrap();
        let options = RunOptions {
            from: None,
            to: None,
            set: Vec::new(),
            hermetic: false,
            python: false,
            build: build.clone(),
            workers: sc_worker::Workers::default(),
        };
        let mut session = Session::new(Arc::clone(&registry), build, &options.workers)
            .unwrap()
            .with_views(publisher)
            .unwrap();
        session
            .enable_interactive(crate::session::SessionHistoryPolicy::new(2, 1_048_576).unwrap())
            .unwrap();
        let budget = catalog.budget();
        let owner = CommandSession::start(
            session,
            registry,
            options,
            SessionMode::Live,
            &limits,
            1,
            &budget,
        )
        .unwrap();
        let held = owner.handle();
        let descriptors = held.shared.descriptions.retained_bytes();
        owner.join().unwrap();
        catalog.synchronize();
        let after_join = budget.available_bytes();
        assert_eq!(held.status().readiness, Readiness::Ended);
        assert_eq!(held.status().publication, PublicationStatus::Ended);
        assert_eq!(held.status().key, None);
        assert!(!held.status().capabilities.registry_query);
        assert!(!held.status().capabilities.history);
        assert!(!held.status().capabilities.undo);
        assert!(!held.status().capabilities.redo);
        assert_eq!(held.status().command_state, None);
        assert!(
            held.description("db.stats")
                .unwrap()
                .get()
                .contains("params_schema")
        );
        assert_eq!(budget.available_bytes(), after_join);
        drop(held);
        assert!(budget.available_bytes() >= after_join + descriptors);
    }
    struct ActionStore {
        inner: crate::store::CheckpointStore,
        gate: Option<(
            std::sync::mpsc::SyncSender<()>,
            std::sync::mpsc::Receiver<()>,
        )>,
    }
    impl crate::store::StepStore for ActionStore {
        fn supports_recovery_baselines(&self) -> bool {
            true
        }
        fn owns_recovery_baseline(
            &self,
            p: &StepPath,
            h: sc_db::checkpoint::CheckpointHash,
        ) -> bool {
            self.inner.owns_recovery_baseline(p, h)
        }
        fn save(
            &mut self,
            p: &StepPath,
            h: sc_db::checkpoint::CheckpointHash,
            f: sc_api::fact::FactSet,
            db: &sc_db::Db,
        ) -> Result<(), Diagnostic> {
            self.inner.save(p, h, f, db)
        }
        fn load(
            &self,
            p: &StepPath,
            h: sc_db::checkpoint::CheckpointHash,
        ) -> Result<crate::store::Loaded, Diagnostic> {
            self.inner.load(p, h)
        }
        fn alias(
            &mut self,
            p: &StepPath,
            h: sc_db::checkpoint::CheckpointHash,
            i: &StepPath,
            ih: sc_db::checkpoint::CheckpointHash,
        ) -> Result<bool, Diagnostic> {
            self.inner.alias(p, h, i, ih)
        }
        fn save_recovery_baseline(
            &mut self,
            p: &StepPath,
            h: sc_db::checkpoint::CheckpointHash,
            f: sc_api::fact::FactSet,
            db: &sc_db::Db,
        ) -> Result<(), Diagnostic> {
            self.inner.save_recovery_baseline(p, h, f, db)?;
            if let Some((entered, release)) = self.gate.take() {
                entered.send(()).unwrap();
                release.recv().unwrap();
            }
            Ok(())
        }
        fn discard_recovery_baseline(
            &mut self,
            p: &StepPath,
            h: sc_db::checkpoint::CheckpointHash,
        ) -> Result<(), Diagnostic> {
            self.inner.discard_recovery_baseline(p, h)
        }
    }
    struct ActionHarness {
        owner: Option<CommandSession>,
        server: Option<crate::view::server::ReadOnlyServer>,
        handle: WriterHandle,
        startup: Arc<(Mutex<bool>, Condvar)>,
        release: std::sync::mpsc::SyncSender<()>,
        entered: std::sync::mpsc::Receiver<()>,
    }
    impl Drop for ActionHarness {
        fn drop(&mut self) {
            *lock(&self.startup.0) = true;
            self.startup.1.notify_all();
            let _ = self.release.try_send(());
            if let Some(server) = self.server.take() {
                let _ = server.join();
            }
            if let Some(owner) = self.owner.take() {
                let _ = owner.join();
            }
        }
    }
    impl ActionHarness {
        #[allow(
            clippy::too_many_lines,
            reason = "one real owner fixture prepares a reversible slot and deterministic worker/store boundaries"
        )]
        fn new(pending: bool, block_baseline: bool, redo: bool) -> Self {
            use sc_api::command::Registry as _;
            let build = crate::BuildId::from_parts("0.0.0", Some("abc"), false);
            let registry = Arc::new(
                Registry::standard_with_extra(&build, |r| {
                    r.add(Box::new(NeverRun(Arc::new(
                        std::sync::atomic::AtomicUsize::new(0),
                    ))));
                })
                .unwrap(),
            );
            let limits = sc_view::limits::Limits::default();
            let (catalog, publisher) = crate::view::ViewCatalog::new_with_metadata(
                &limits,
                crate::view::ViewConfig {
                    handoff_slots: 4,
                    anchors: 4,
                    poll_interval: std::time::Duration::from_millis(1),
                },
                Arc::new(crate::view::SystemClock::default()),
                crate::view::metadata::FrozenMetadataPolicy::from_limits(&limits, 100_000).unwrap(),
                None,
            )
            .unwrap();
            let catalog = Arc::new(catalog);
            let options = RunOptions {
                from: None,
                to: None,
                set: Vec::new(),
                hermetic: false,
                python: false,
                build: build.clone(),
                workers: sc_worker::Workers::default(),
            };
            let (entered_tx, entered) = std::sync::mpsc::sync_channel(1);
            let (release, release_rx) = std::sync::mpsc::sync_channel(1);
            let mut session = Session::new(Arc::clone(&registry), build.clone(), &options.workers)
                .unwrap()
                .with_views(publisher)
                .unwrap();
            session
                .replace_store(Box::new(ActionStore {
                    inner: crate::store::CheckpointStore::temp(&build, &options.workers).unwrap(),
                    gate: block_baseline.then_some((entered_tx, release_rx)),
                }))
                .unwrap();
            session
                .enable_interactive(
                    crate::session::SessionHistoryPolicy::new(8, 1_048_576).unwrap(),
                )
                .unwrap();
            let step = Step {
                path: StepPath::parse("seed").unwrap(),
                command: "test.never".into(),
                params: serde_json::json!({}),
                knobs: toml::Table::new(),
                input: None,
                enabled: true,
                pre: Vec::new(),
                post: Vec::new(),
            };
            assert_eq!(
                session
                    .run_interactive(
                        session.canonical_command_key().unwrap(),
                        step,
                        &options,
                        &mut []
                    )
                    .unwrap()
                    .disposition,
                InteractiveDisposition::Accepted
            );
            if redo {
                session
                    .undo_interactive(session.command_state_key().unwrap())
                    .unwrap();
            }
            let identity = session.view_session().unwrap();
            let budget = catalog.budget();
            let startup = Arc::new((Mutex::new(!pending), Condvar::new()));
            let held = Arc::clone(&startup);
            let owner = CommandSession::start_at_boundary(
                session,
                registry,
                options,
                SessionMode::Live,
                &limits,
                1,
                &budget,
                move || {
                    let mut open = lock(&held.0);
                    while !*open {
                        open = held.1.wait(open).unwrap();
                    }
                },
            )
            .unwrap();
            let handle = owner.handle();
            let server = crate::view::server::ReadOnlyServer::with_commands(
                catalog,
                identity,
                limits,
                crate::view::server::ServerConfig {
                    poll_interval: std::time::Duration::from_millis(1),
                    cancel_requests: 1,
                },
                None,
                Some(handle.clone()),
            )
            .unwrap();
            Self {
                owner: Some(owner),
                server: Some(server),
                handle,
                startup,
                release,
                entered,
            }
        }
        fn socket(&self) -> std::os::unix::net::UnixStream {
            let (mut client, socket) = std::os::unix::net::UnixStream::pair().unwrap();
            client
                .set_read_timeout(Some(std::time::Duration::from_secs(60)))
                .unwrap();
            self.server.as_ref().unwrap().attach(socket).unwrap();
            action_send(
                &mut client,
                1,
                "hello",
                serde_json::json!({"version":{"major":1,"minor":10}}),
            );
            assert!(action_reply(&mut client, 1).get("result").is_some());
            client
        }
    }
    fn action_send(
        client: &mut std::os::unix::net::UnixStream,
        id: u64,
        method: &str,
        params: serde_json::Value,
    ) {
        use std::io::Write;
        let payload=serde_json::to_vec(&serde_json::json!({"jsonrpc":"2.0","id":id.to_string(),"method":method,"params":params})).unwrap();
        drop(params);
        client
            .write_all(
                &sc_view::frame::encode_frame(
                    &sc_view::frame::Frame {
                        kind: sc_view::frame::FrameKind::Json,
                        request_id: id,
                        payload,
                    },
                    &sc_view::limits::Limits::default(),
                )
                .unwrap(),
            )
            .unwrap();
    }
    fn action_reply(client: &mut std::os::unix::net::UnixStream, id: u64) -> serde_json::Value {
        use std::io::Read;
        let mut header = [0; sc_view::frame::HEADER_BYTES];
        client.read_exact(&mut header).unwrap();
        let header =
            sc_view::frame::FrameHeader::decode(&header, &sc_view::limits::Limits::default())
                .unwrap();
        assert_eq!(header.request_id, id);
        let mut payload = vec![0; header.payload_bytes];
        client.read_exact(&mut payload).unwrap();
        serde_json::from_slice(&payload).unwrap()
    }
    #[test]
    #[allow(
        clippy::disallowed_methods,
        reason = "bounded test scheduling deadline; wall time does not enter engine results"
    )]
    fn detached_pending_actions_do_not_run_or_retain_input_and_terminal_credit() {
        for redo in [false, true] {
            let fixture = ActionHarness::new(true, false, redo);
            let mut socket = fixture.socket();
            let token = fixture.handle.status().command_state.unwrap();
            let before = fixture.handle.shared.state.lock().unwrap().next;
            action_send(
                &mut socket,
                2,
                if redo { "redo" } else { "undo" },
                serde_json::json!({"expected":token}),
            );
            action_send(&mut socket, 3, "session_status", serde_json::json!({}));
            assert_eq!(action_reply(&mut socket, 3)["result"]["activity"], "busy");
            assert!(
                lock(&fixture.handle.shared.state)
                    .slots
                    .iter()
                    .any(|slot| slot.work.is_some())
            );
            socket.shutdown(std::net::Shutdown::Both).unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
            while fixture.handle.status().activity == SessionActivity::Busy {
                assert!(std::time::Instant::now() < deadline);
                thread::sleep(std::time::Duration::from_millis(1));
            }
            assert_eq!(fixture.handle.status().command_state, Some(token));
            assert_eq!(lock(&fixture.handle.shared.state).next, before + 1);
            assert!(
                lock(&fixture.handle.shared.state)
                    .slots
                    .iter()
                    .all(|slot| slot.ticket.is_none()
                        && slot.work.is_none()
                        && slot.output.is_none())
            );
        }
    }
    #[test]
    #[allow(
        clippy::disallowed_methods,
        reason = "bounded test scheduling deadline; wall time does not enter engine results"
    )]
    fn detached_running_action_finishes_and_remains_busy_until_store_acceptance() {
        let fixture = ActionHarness::new(false, true, false);
        let mut socket = fixture.socket();
        let token = fixture.handle.status().command_state.unwrap();
        action_send(
            &mut socket,
            2,
            "undo",
            serde_json::json!({"expected":token}),
        );
        fixture
            .entered
            .recv_timeout(std::time::Duration::from_secs(60))
            .unwrap();
        action_send(
            &mut socket,
            3,
            "cancel_command",
            serde_json::json!({"request":2}),
        );
        assert_eq!(
            action_reply(&mut socket, 3)["result"]["state"],
            "not_cancellable"
        );
        socket.shutdown(std::net::Shutdown::Both).unwrap();
        let mut observer = fixture.socket();
        action_send(
            &mut observer,
            2,
            "undo",
            serde_json::json!({"expected":token}),
        );
        assert_eq!(action_reply(&mut observer, 2)["error"]["code"], -32007);
        fixture.release.send(()).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while fixture.handle.status().activity == SessionActivity::Busy {
            assert!(std::time::Instant::now() < deadline);
            thread::sleep(std::time::Duration::from_millis(1));
        }
        let current = fixture.handle.status().command_state.unwrap();
        assert_eq!(current.revision, token.revision + 1);
        assert_eq!(current.view, token.view);
        action_send(
            &mut observer,
            3,
            "redo",
            serde_json::json!({"expected":current}),
        );
        assert_eq!(
            action_reply(&mut observer, 3)["result"]["outcome"],
            "accepted"
        );
    }
    #[test]
    fn stale_action_refuses_before_ticket_reservation_and_worker_rechecks_authority() {
        let fixture = ActionHarness::new(true, false, false);
        let mut socket = fixture.socket();
        let token = fixture.handle.status().command_state.unwrap();
        let stale = sc_view::CommandStateKey {
            revision: token.revision - 1,
            ..token
        };
        let next = lock(&fixture.handle.shared.state).next;
        action_send(
            &mut socket,
            2,
            "undo",
            serde_json::json!({"expected":stale}),
        );
        let error = action_reply(&mut socket, 2);
        assert_eq!(error["error"]["code"], -32009);
        assert_eq!(lock(&fixture.handle.shared.state).next, next);
        assert_eq!(fixture.handle.status().activity, SessionActivity::Idle);
        assert_eq!(
            check_action_authority(Some(token), stale).unwrap_err().kind,
            ErrorKind::StaleCommandState
        );
    }
}
