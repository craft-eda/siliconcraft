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
fn error(kind: ErrorKind, message: &str) -> ViewError {
    ViewError::new(kind, message)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CommandTicket {
    sequence: u64,
    client: ClientId,
    request: RequestId,
}
struct Work {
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
        let bytes = slots
            .checked_mul(std::mem::size_of::<Slot>())
            .and_then(|n| {
                n.checked_add(
                    std::mem::size_of::<Shared>()
                        + std::mem::size_of::<Self>()
                        + 2 * std::mem::size_of::<usize>()
                        + commands::ENCODING_SCRATCH_BYTES,
                )
            })
            .and_then(|n| n.checked_add(crate::view::command_synchronization_bytes()?))
            .ok_or_else(|| error(ErrorKind::ResourceExhausted, "command bookkeeping overflow"))?;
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
                        undo: false,
                        redo: false,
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
    #[allow(
        clippy::too_many_lines,
        reason = "one atomic admission gate transfers all command owners before publishing Pending"
    )]
    pub(crate) fn try_command(
        &self,
        client: ClientId,
        request: RequestId,
        raw: Vec<u8>,
        input: ViewReservation,
        output: CommandBuffer,
    ) -> Result<CommandTicket, ViewError> {
        let sc_view::rpc::Incoming::Request(envelope) =
            sc_view::rpc::decode(&raw, request.0, &self.shared.limits)
                .map_err(|failure| failure.error)?
        else {
            return Err(error(
                ErrorKind::InvalidRequest,
                "command notification unsupported",
            ));
        };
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
        let mut state = lock(&self.shared.state);
        if state.closed {
            return Err(error(
                ErrorKind::Unavailable,
                "command owner is shutting down",
            ));
        }
        if state.status.key != Some(command.expected) {
            return Err(error(
                ErrorKind::StaleView,
                "command key does not match current Session",
            ));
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
        drop(command);
        drop(envelope);
        state.slots[slot] = Slot {
            ticket: Some(ticket),
            work: Some(Work {
                raw,
                _input: input,
                output,
            }),
            output: None,
            detached: false,
            cancellable,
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
                self.shared.cancel.request();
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
            raw,
            _input: input_credit,
            output,
        } = work;
        let response = execute(shared, session, options, &raw, sequence, mode);
        drop(raw);
        drop(input_credit);
        let output = output.encode(response);
        let observation = session.interactive_state();
        let mut state = lock(&shared.state);
        state.status.key = observation.key;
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
) -> CommandResponse {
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
                    _ => ErrorKind::ResourceExhausted,
                },
                "interactive command admission refused",
            ))),
        }
    })();
    let state = session.interactive_state();
    CommandResponse {
        key: state.key,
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
    }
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
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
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
            serde_json::json!({"version":{"major":1,"minor":6}}),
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
        assert_eq!(busy["result"]["capabilities"]["undo"], false);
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
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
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
}
