//! Bounded read-only serving over caller-supplied local streams.
//!
//! One nonblocking I/O scheduler owns socket progress and deadline scans. Separate
//! workers own query execution. No server path calls or cancels an engine job.
pub(crate) mod output;
mod readiness;
#[cfg(test)]
mod tests;
pub(crate) mod wire;

use super::{ClientId, Lease, ViewBudget, ViewCatalog, ViewReservation};
use sc_kernel::Job;
use sc_view::{
    LeaseId, SessionId, ViewKey,
    error::{ErrorKind, ViewError},
    frame::{FrameHeader, FrameKind, HEADER_BYTES},
    limits::Limits,
    request, response, rpc,
};
use std::{
    collections::VecDeque,
    io::{self, Read, Write},
    net::Shutdown,
    os::unix::net::UnixStream,
    sync::{
        Arc, Condvar, Mutex, MutexGuard, TryLockError,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
fn error(kind: ErrorKind, message: &str) -> ViewError {
    ViewError::new(kind, message)
}
fn exhausted(message: &str) -> ViewError {
    error(ErrorKind::ResourceExhausted, message)
}
#[allow(
    clippy::disallowed_methods,
    reason = "transient service deadlines use a monotonic clock"
)]
fn now() -> Instant {
    Instant::now()
}
fn vector<T>(capacity: usize) -> Result<Vec<T>, ViewError> {
    let mut v = Vec::new();
    v.try_reserve_exact(capacity)
        .map_err(|_| exhausted("cannot allocate server capacity"))?;
    Ok(v)
}
fn capacity(value: u64) -> Result<usize, ViewError> {
    usize::try_from(value).map_err(|_| exhausted("server capacity exceeds platform"))
}

/// Explicit runtime setting. There is no implicit polling interval.
#[derive(Clone, Copy, Debug)]
pub struct ServerConfig {
    pub poll_interval: Duration,
    /// Explicit cancellation slots and prepaid output allowance within the client cap.
    pub cancel_requests: usize,
}
/// Generate a new independent server identity using the operating system source.
///
/// # Errors
/// Returns unavailable on an OS entropy failure, without a fallback identity.
pub fn fresh_session() -> Result<SessionId, ViewError> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes)
        .map_err(|_| error(ErrorKind::Unavailable, "session entropy unavailable"))?;
    Ok(SessionId(bytes))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ActiveWork {
    Query,
    Command,
}
struct Active {
    id: u64,
    job: Job,
    deadline: Instant,
    ready: bool,
    deadline_expired: bool,
    control: bool,
    work: ActiveWork,
    ticket: Option<crate::command_session::CommandTicket>,
}
struct Input {
    header: [u8; HEADER_BYTES],
    have: usize,
    boundary: Option<FrameHeader>,
    payload: Vec<u8>,
    read: usize,
    credit: Option<ViewReservation>,
}
impl Input {
    fn new() -> Self {
        Self {
            header: [0; HEADER_BYTES],
            have: 0,
            boundary: None,
            payload: Vec::new(),
            read: 0,
            credit: None,
        }
    }
}
pub(crate) struct Output {
    bytes: Vec<u8>,
    written: usize,
    id: u64,
    completion: bool,
    _claim: output::Claim,
}
struct Connection {
    input: Input,
    hello: bool,
    last_id: u64,
    leases: Vec<Lease>,
    active: Vec<Active>,
    output: VecDeque<Output>,
    output_bytes: usize,
    output_budget: Arc<output::Budget>,
    closed: bool,
}
struct Client {
    id: ClientId,
    socket: UnixStream,
    state: Mutex<Connection>,
    _credit: ViewReservation,
}
struct Task {
    client: Arc<Client>,
    id: u64,
    query: Query,
    _credit: ViewReservation,
}
#[derive(Debug)]
enum Query {
    Observations(sc_view::observation::ObservationsQuery),
    Tile(request::TileQuery),
    Properties(request::PropertiesQuery),
    Hierarchy(request::HierarchyQuery),
    Search(request::SearchQuery),
    Net(request::NetQuery),
    Timing(request::TimingQuery),
    History(request::HistoryQuery),
}
impl Query {
    fn lease(&self) -> Option<(LeaseId, ViewKey)> {
        Some(match self {
            Self::Observations(_) => return None,
            Self::Tile(q) => (q.lease, q.key),
            Self::Properties(q) => (q.lease, q.key),
            Self::Hierarchy(q) => (q.lease, q.key),
            Self::Search(q) => (q.lease, q.key),
            Self::Net(q) => (q.lease, q.key),
            Self::Timing(q) => (q.lease, q.key),
            Self::History(q) => (q.lease, q.key),
        })
    }
}
fn observation_reader(
    s: &Shared,
    query: &Query,
) -> Result<super::telemetry::TelemetryReader, ViewError> {
    let Query::Observations(query) = query else {
        return Err(error(ErrorKind::Internal, "observation query invariant"));
    };
    if query.session != s.session {
        return Err(error(
            ErrorKind::InvalidRequest,
            "observation session mismatch",
        ));
    }
    s.writer
        .as_ref()
        .and_then(crate::command_session::WriterHandle::observations)
        .ok_or_else(|| error(ErrorKind::Unavailable, "observations are unavailable"))
}
struct State {
    clients: Vec<Arc<Client>>,
    queue: VecDeque<Task>,
}
struct Shared {
    wake: readiness::Wake,
    readiness_failed: AtomicBool,
    state: Mutex<State>,
    changed: Condvar,
    closed: AtomicBool,
    catalog: Arc<ViewCatalog>,
    session: SessionId,
    limits: Limits,
    config: ServerConfig,
    timing: Option<sc_view::timing::Digest32>,
    writer: Option<crate::command_session::WriterHandle>,
    _credit: ViewReservation,
}
/// Dropping the handle requests shutdown without joining or reclaiming a publisher.
/// Call `join` from a non-producer thread to wait for the server's own threads.
pub struct ReadOnlyServer {
    threads: Mutex<Vec<JoinHandle<()>>>,
    shared: Arc<Shared>,
}
impl ReadOnlyServer {
    /// Start the scheduler and exactly the resolved number of separate query workers.
    /// The caller supplies the publication session and retains publisher ownership.
    ///
    /// # Errors
    /// Rejects invalid limits/settings, insufficient shared credit and thread failure.
    pub fn new(
        catalog: Arc<ViewCatalog>,
        session: SessionId,
        limits: Limits,
        config: ServerConfig,
    ) -> Result<Self, ViewError> {
        Self::with_timing(catalog, session, limits, config, None)
    }
    /// Starts a service with an explicitly resolved timing configuration identity.
    /// Positive analysis remains unavailable until bounded engine APIs exist.
    /// # Errors
    /// Returns the same admission and startup errors as `new`.
    pub fn with_timing(
        catalog: Arc<ViewCatalog>,
        session: SessionId,
        limits: Limits,
        config: ServerConfig,
        timing: Option<&super::timing_config::ResolvedTimingConfig>,
    ) -> Result<Self, ViewError> {
        Self::with_commands(catalog, session, limits, config, timing, None)
    }
    /// Start the sole dispatcher with an optional serialized command authority.
    /// # Errors
    /// Refuses invalid service limits and command receipt capacity before startup.
    pub fn with_commands(
        catalog: Arc<ViewCatalog>,
        session: SessionId,
        limits: Limits,
        config: ServerConfig,
        timing: Option<&super::timing_config::ResolvedTimingConfig>,
        writer: Option<crate::command_session::WriterHandle>,
    ) -> Result<Self, ViewError> {
        limits.validate_config()?;
        validate_writer(writer.as_ref(), session, &limits, config)?;
        if !catalog.matches_configuration(timing) {
            return Err(error(
                ErrorKind::InvalidParams,
                "server analysis configuration does not match frozen publication configuration",
            ));
        }
        output::control_bytes(&limits, config.cancel_requests)?;
        readiness::validate_interval(config.poll_interval)?;
        if !catalog.matches_policy(&limits) {
            return Err(error(
                ErrorKind::InvalidParams,
                "server budget or lease policy does not match catalog",
            ));
        }
        if config.poll_interval.is_zero()
            || config.poll_interval > Duration::from_millis(limits.query_soft_deadline_ms)
        {
            return Err(error(
                ErrorKind::InvalidParams,
                "server requires a positive poll interval no longer than the query deadline",
            ));
        }
        let connections = capacity(limits.connections)?;
        let lease_capacity = capacity(limits.lease_per_client)?;
        let lease_bytes = sc_db::accounting::fresh_vec_layout::<Lease>(lease_capacity)
            .map_err(|_| exhausted("connection lease index layout unavailable"))?
            .size();
        let queue_capacity = capacity(limits.query_queue)?;
        let workers = capacity(limits.query_workers)?;
        let count = workers
            .checked_add(1)
            .ok_or_else(|| exhausted("server thread count overflow"))?;
        let wait_bytes = readiness::scratch_bytes(connections)?;
        let fixed = connections
            .checked_mul(std::mem::size_of::<Arc<Client>>())
            .and_then(|n| n.checked_add(lease_bytes.checked_mul(connections)?))
            .and_then(|n| n.checked_add(queue_capacity.checked_mul(std::mem::size_of::<Task>())?))
            .and_then(|n| n.checked_add(count.checked_mul(std::mem::size_of::<JoinHandle<()>>())?))
            .and_then(|n| {
                n.checked_add(std::mem::size_of::<Shared>() + std::mem::size_of::<Self>() + 64)
            })
            .and_then(|n| n.checked_add(super::publication::synchronization_bytes(1)?))
            .and_then(|n| n.checked_add(wait_bytes))
            .ok_or_else(|| exhausted("server bookkeeping size overflow"))?;
        let credit = catalog.budget().reserve(fixed)?;
        let clients = vector(connections)?;
        let mut queue = VecDeque::new();
        queue
            .try_reserve_exact(queue_capacity)
            .map_err(|_| exhausted("cannot allocate query queue"))?;
        let shared = Arc::new(Shared {
            wake: readiness::Wake::new()?,
            readiness_failed: AtomicBool::new(false),
            state: Mutex::new(State { clients, queue }),
            changed: Condvar::new(),
            closed: AtomicBool::new(false),
            catalog,
            session,
            limits,
            config,
            timing: timing.map(super::timing_config::ResolvedTimingConfig::digest),
            writer,
            _credit: credit,
        });
        let mut threads = vector(count)?;
        for index in 0..count {
            let s = Arc::clone(&shared);
            let spawn = thread::Builder::new()
                .name(if index == 0 {
                    "view-stream".into()
                } else {
                    format!("view-query-{index}")
                })
                .spawn(move || {
                    if index == 0 {
                        scheduler(&s);
                    } else {
                        worker(&s);
                    }
                });
            if let Ok(handle) = spawn {
                threads.push(handle);
            } else {
                stop_started_threads(&shared, threads);
                return Err(error(
                    ErrorKind::Unavailable,
                    "cannot start view server thread",
                ));
            }
        }
        Ok(Self {
            shared,
            threads: Mutex::new(threads),
        })
    }
    /// Admit a connected stream. Discovery and filesystem ownership belong to the caller.
    ///
    /// # Errors
    /// Rejects shutdown, the connection limit, shared byte exhaustion and socket errors.
    pub fn attach(&self, socket: UnixStream) -> Result<(), ViewError> {
        self.attach_with_peer_check(socket, super::peer::same_user)
    }
    pub(crate) fn attach_with_peer_check(
        &self,
        socket: UnixStream,
        peer_check: impl FnOnce(&UnixStream) -> Result<(), ViewError>,
    ) -> Result<(), ViewError> {
        let s = &self.shared;
        if s.writer.is_some() {
            peer_check(&socket)?;
        }
        let mut state = lock(&s.state);
        if s.closed.load(Ordering::Acquire) {
            return Err(error(ErrorKind::Unavailable, "server is shutting down"));
        }
        if state.clients.len() as u64 >= s.limits.connections {
            return Err(exhausted("connection limit reached"));
        }
        let slots = capacity(s.limits.requests_per_client)?
            .checked_add(s.config.cancel_requests)
            .ok_or_else(|| exhausted("request entry count overflow"))?;
        let output_slots = slots
            .checked_add(1)
            .ok_or_else(|| exhausted("output entry count overflow"))?;
        // Job owns two small Arcs. The 256-byte bound includes both allocations,
        // their headers, and the fixed active descriptor on the audited targets.
        let charge = slots
            .checked_mul(std::mem::size_of::<Active>() + 256)
            .and_then(|n| n.checked_add(output_slots.checked_mul(std::mem::size_of::<Output>())?))
            .and_then(|n| {
                n.checked_add(
                    std::mem::size_of::<Client>() + std::mem::size_of::<output::Budget>() + 80,
                )
            })
            .and_then(|n| n.checked_add(super::publication::synchronization_bytes(1)?))
            .ok_or_else(|| exhausted("connection bookkeeping overflow"))?;
        let credit = s.catalog.budget().reserve(charge)?;
        socket
            .set_nonblocking(true)
            .map_err(|_| error(ErrorKind::Unavailable, "cannot configure local stream"))?;
        let active = vector(slots)?;
        // All connection index backing is prepaid by Shared's aggregate startup credit.
        let lease_capacity = capacity(s.limits.lease_per_client)?;
        let leases = vector(lease_capacity)?;
        if leases.capacity() != lease_capacity {
            return Err(exhausted(
                "connection lease capacity differs from admitted layout",
            ));
        }
        let mut output = VecDeque::new();
        output
            .try_reserve_exact(output_slots)
            .map_err(|_| exhausted("cannot allocate output queue"))?;
        let output_budget = output::Budget::new(s)?;
        let id = s.catalog.allocate_client()?;
        state.clients.push(Arc::new(Client {
            id,
            socket,
            state: Mutex::new(Connection {
                input: Input::new(),
                hello: false,
                last_id: 0,
                leases,
                active,
                output,
                output_bytes: 0,
                output_budget,
                closed: false,
            }),
            _credit: credit,
        }));
        drop(state);
        external_changed(s);
        s.changed.notify_all();
        Ok(())
    }
    /// Request nonblocking shutdown. The scheduler interrupts all owned streams.
    pub fn shutdown(&self) {
        request_shutdown(&self.shared);
    }
    /// Wait for server threads. Never call on the producer path.
    ///
    /// # Errors
    /// Reports an unexpected server thread failure.
    pub fn join(&self) -> Result<(), ViewError> {
        self.shutdown();
        let mut threads = lock(&self.threads);
        let mut failed = false;
        for thread in threads.drain(..) {
            failed |= thread.join().is_err();
        }
        if failed {
            Err(error(ErrorKind::Internal, "view server thread failed"))
        } else if self.shared.readiness_failed.load(Ordering::Acquire) {
            Err(error(ErrorKind::Unavailable, "view readiness failed"))
        } else {
            Ok(())
        }
    }
}
fn readiness_failed(s: &Shared) {
    s.readiness_failed.store(true, Ordering::Release);
    s.closed.store(true, Ordering::Release);
    s.changed.notify_all();
}
fn external_changed(s: &Shared) {
    if !s.readiness_failed.load(Ordering::Acquire) && s.wake.notify().is_err() {
        readiness_failed(s);
    }
}
fn request_shutdown(s: &Shared) {
    if !s.closed.swap(true, Ordering::AcqRel) {
        external_changed(s);
    }
    s.changed.notify_all();
}
fn stop_started_threads(s: &Shared, threads: Vec<JoinHandle<()>>) {
    request_shutdown(s);
    for handle in threads {
        let _ = handle.join();
    }
}
impl Drop for ReadOnlyServer {
    fn drop(&mut self) {
        self.shutdown();
    }
}
fn owned(c: &Connection, lease: LeaseId, key: ViewKey) -> Result<(), ViewError> {
    let current = c
        .leases
        .iter()
        .find(|current| current.id == lease)
        .ok_or_else(|| error(ErrorKind::LeaseExpired, "connection lease expired"))?;
    if current.key != key {
        return Err(error(
            ErrorKind::StaleView,
            "view key does not match connection lease",
        ));
    }
    Ok(())
}
fn disconnect(s: &Shared, client: &Client, c: &mut Connection) {
    if let Some(writer) = &s.writer {
        writer.detach(client.id);
    }
    c.closed = true;
    c.output_budget.closed.store(true, Ordering::Release);
    for active in &c.active {
        active.job.cancel();
    }
    c.output.clear();
    c.output_bytes = 0;
    c.leases.clear();
    c.input = Input::new();
    let _ = client.socket.shutdown(Shutdown::Both);
    s.catalog.disconnect(client.id);
}
fn scheduler(s: &Shared) {
    let mut state = lock(&s.state);
    loop {
        let closed = s.closed.load(Ordering::Acquire);
        let productive = progress_clients(s, &mut state, closed);
        if closed && state.clients.is_empty() {
            state.queue.clear();
            s.changed.notify_all();
            return;
        }
        notify_workers(s);
        state = wait_after_pass(s, state, productive).unwrap_or_else(|| lock(&s.state));
    }
}
fn notify_workers(s: &Shared) {
    s.changed.notify_all();
}
fn progress_clients(s: &Shared, state: &mut State, closed: bool) -> bool {
    let mut productive = false;
    let State { clients, queue, .. } = state;
    clients.retain(|client| {
        let mut c = match client.state.try_lock() {
            Ok(c) => c,
            Err(TryLockError::Poisoned(e)) => e.into_inner(),
            Err(TryLockError::WouldBlock) => return true,
        };
        if closed || c.closed {
            disconnect(s, client, &mut c);
            return false;
        }
        let at = now();
        for active in &mut c.active {
            if active.work == ActiveWork::Query && !active.ready && at >= active.deadline {
                active.deadline_expired = true;
                active.job.cancel();
            }
        }
        if let Ok(advanced) = progress(s, client, &mut c, queue) {
            productive |= advanced;
        } else {
            disconnect(s, client, &mut c);
            return false;
        }
        true
    });
    productive
}
fn wait_after_pass<'a>(
    s: &'a Shared,
    state: MutexGuard<'a, State>,
    productive: bool,
) -> Option<MutexGuard<'a, State>> {
    if productive {
        drop(state);
        return None;
    }
    if s.closed.load(Ordering::Acquire) || s.readiness_failed.load(Ordering::Acquire) {
        return Some(
            s.changed
                .wait_timeout(state, s.config.poll_interval)
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0,
        );
    }
    let entries = readiness::snapshot(s, &state);
    drop(state);
    if entries
        .and_then(|entries| readiness::wait(s, &entries))
        .is_err()
    {
        readiness_failed(s);
    }
    Some(lock(&s.state))
}
#[allow(
    clippy::too_many_lines,
    reason = "one bounded stream quantum keeps byte progress and partial-frame ownership together"
)]
fn progress(
    s: &Shared,
    client: &Arc<Client>,
    c: &mut Connection,
    queue: &mut VecDeque<Task>,
) -> Result<bool, ViewError> {
    progress_with_reserve(s, client, c, queue, ViewBudget::try_reserve)
}

#[allow(
    clippy::too_many_lines,
    reason = "one bounded stream quantum keeps byte progress and partial-frame ownership together"
)]
fn progress_with_reserve(
    s: &Shared,
    client: &Arc<Client>,
    c: &mut Connection,
    queue: &mut VecDeque<Task>,
    mut reserve: impl FnMut(&ViewBudget, usize) -> Result<Option<ViewReservation>, ViewError>,
) -> Result<bool, ViewError> {
    let mut productive = false;
    if let Some(writer) = &s.writer {
        for index in 0..c.active.len() {
            if let Some(ticket) = c.active[index].ticket
                && let Some(output) = writer.poll(ticket)
            {
                c.active[index].ticket = None;
                publish(c, output)?;
            }
        }
    }
    // At most one bounded read and write per client per scheduler pass.
    if let Some(front) = c.output.front_mut() {
        match (&client.socket).write(&front.bytes[front.written..]) {
            Ok(0) => return Err(error(ErrorKind::Unavailable, "stream closed during output")),
            Ok(n) => {
                front.written += n;
                productive = true;
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
            Err(_) => return Err(error(ErrorKind::Unavailable, "stream output failed")),
        }
        if front.written == front.bytes.len() {
            let out = c
                .output
                .pop_front()
                .ok_or_else(|| error(ErrorKind::Internal, "output invariant"))?;
            c.output_bytes = c
                .output_bytes
                .checked_sub(out.bytes.len())
                .ok_or_else(|| error(ErrorKind::Internal, "output byte accounting underflow"))?;
            if out.completion {
                c.active.retain(|a| a.id != out.id);
            }
            drop(out);
        }
    }
    let input = &mut c.input;
    if input.have < HEADER_BYTES {
        match (&client.socket).read(&mut input.header[input.have..]) {
            Ok(0) => return Err(error(ErrorKind::Parse, "EOF in stream")),
            Ok(n) => {
                input.have += n;
                productive = true;
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(productive),
            Err(_) => return Err(error(ErrorKind::Unavailable, "stream input failed")),
        }
        if input.have < HEADER_BYTES {
            return Ok(productive);
        }
        let boundary = FrameHeader::decode(&input.header, &s.limits)?;
        if boundary.kind != FrameKind::Json {
            return Err(error(
                ErrorKind::InvalidRequest,
                "client tile frames are unsupported",
            ));
        }
        input.boundary = Some(boundary);
    }
    if input.credit.is_none() {
        let boundary = input
            .boundary
            .as_ref()
            .ok_or_else(|| error(ErrorKind::Internal, "input boundary invariant"))?;
        // Payload, serde's bounded temporary strings, and typed request strings may
        // coexist. Eight input lengths cover these copies; no Value tree is built.
        let charge = boundary
            .payload_bytes
            .checked_mul(8)
            .and_then(|n| n.checked_add(4096))
            .ok_or_else(|| exhausted("request scratch size overflow"))?;
        let Some(credit) = reserve(&s.catalog.budget(), charge)? else {
            // The header remains inline. One CAS is attempted on the next full
            // client pass; socket readiness or the poll timeout wakes that pass.
            return Ok(productive);
        };
        input.credit = Some(credit);
        input.payload = vector(boundary.payload_bytes)?;
        input.payload.resize(boundary.payload_bytes, 0);
    }
    if input.read < input.payload.len() {
        match (&client.socket).read(&mut input.payload[input.read..]) {
            Ok(0) => return Err(error(ErrorKind::Parse, "truncated frame at EOF")),
            Ok(n) => {
                input.read += n;
                productive = true;
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(productive),
            Err(_) => return Err(error(ErrorKind::Unavailable, "stream input failed")),
        }
        if input.read < input.payload.len() {
            return Ok(productive);
        }
    }
    let mut input = std::mem::replace(&mut c.input, Input::new());
    let header = input
        .boundary
        .ok_or_else(|| error(ErrorKind::Internal, "input boundary invariant"))?;
    match rpc::decode(&input.payload, header.request_id, &s.limits) {
        Ok(rpc::Incoming::Notification) => {
            return Err(error(
                ErrorKind::InvalidRequest,
                "client notifications are unsupported",
            ));
        }
        Err(failure) => unadmitted_error(s, c, failure.id.map_or(0, |id| id.0), failure.error)?,
        Ok(rpc::Incoming::Request(request)) => {
            dispatch(s, client, c, queue, &request, &mut input.credit)?;
        }
    }
    if c.active.iter().any(|active| {
        active.id == header.request_id
            && active.work == ActiveWork::Command
            && !active.ready
            && active.ticket.is_none()
    }) {
        submit_command_input(s, client, c, input, header.request_id)?;
    }
    Ok(productive)
}
fn submit_command_input(
    s: &Shared,
    client: &Client,
    c: &mut Connection,
    mut input: Input,
    id: u64,
) -> Result<(), ViewError> {
    let admission = (|| {
        let writer = s
            .writer
            .as_ref()
            .ok_or_else(|| error(ErrorKind::ReadOnly, "server has no command owner"))?;
        let output = wire::command_buffer(s, c, id)?;
        let action=sc_view::rpc::decode(&input.payload,id,&s.limits).is_ok_and(|envelope|matches!(envelope,sc_view::rpc::Incoming::Request(request) if request.method=="undo" || request.method=="redo"));
        let submit = if action {
            crate::command_session::WriterHandle::try_action
        } else {
            crate::command_session::WriterHandle::try_command
        };
        submit(
            writer,
            client.id,
            sc_view::RequestId(id),
            input.payload,
            input
                .credit
                .take()
                .ok_or_else(|| error(ErrorKind::Internal, "command input credit missing"))?,
            output,
        )
    })();
    match admission {
        Ok(ticket) => {
            if let Some(active) = c.active.iter_mut().find(|active| active.id == id) {
                active.ticket = Some(ticket);
            }
        }
        Err(error) => respond_error(s, c, id, error)?,
    }
    Ok(())
}
fn validate_writer(
    writer: Option<&crate::command_session::WriterHandle>,
    session: SessionId,
    limits: &Limits,
    config: ServerConfig,
) -> Result<(), ViewError> {
    if let Some(writer) = writer {
        if writer.status().session != session {
            return Err(error(
                ErrorKind::InvalidParams,
                "command owner session differs from server session",
            ));
        }
        wire::validate_command_limits(limits, config.cancel_requests)?;
    }
    Ok(())
}
fn respond_error(
    s: &Shared,
    c: &mut Connection,
    id: u64,
    error: ViewError,
) -> Result<(), ViewError> {
    let output = wire::failure(s, c, id, error, None)?;
    publish(c, output)?;
    Ok(())
}
fn unadmitted_error(
    s: &Shared,
    c: &mut Connection,
    id: u64,
    error: ViewError,
) -> Result<(), ViewError> {
    let mut output = wire::failure(s, c, id, error, None)?;
    output.completion = false;
    publish(c, output)?;
    Ok(())
}
fn publish(c: &mut Connection, output: Output) -> Result<(), ViewError> {
    let next = c
        .output_bytes
        .checked_add(output.bytes.len())
        .ok_or_else(|| exhausted("output byte accounting overflow"))?;
    if output.completion
        && let Some(active) = c.active.iter_mut().find(|a| a.id == output.id)
    {
        active.ready = true;
    }
    c.output_bytes = next;
    c.output.push_back(output);
    Ok(())
}
fn result<T: serde::Serialize>(
    s: &Shared,
    c: &mut Connection,
    id: u64,
    data: &T,
) -> Result<(), ViewError> {
    let output = wire::success(s, c, id, data, None)?;
    publish(c, output)?;
    Ok(())
}
fn params<T: serde::de::DeserializeOwned + sc_view::Validate>(
    request: &rpc::Request<'_>,
    s: &Shared,
) -> Result<T, ViewError> {
    sc_view::decode_params(
        request
            .params
            .map_or("{}", serde_json::value::RawValue::get),
        &s.limits,
    )
}
fn accepted_lease(s: &Shared, client: &Client, c: &mut Connection) -> Result<Lease, ViewError> {
    c.leases
        .retain(|lease| s.catalog.get(lease.id, lease.key).is_ok());
    if c.leases.len() as u64 >= s.limits.lease_per_client {
        return Err(exhausted("lease limit reached"));
    }
    let lease = s.catalog.acquire_latest(client.id)?;
    if lease.key.session != s.session {
        s.catalog.release(lease.id)?;
        return Err(error(
            ErrorKind::StaleView,
            "catalog session does not match server session",
        ));
    }
    c.leases.push(lease);
    Ok(lease)
}
fn readonly_status(session: SessionId, key: Option<ViewKey>) -> response::SessionStatus {
    let mut status = response::SessionStatus::query_only(session, key);
    status.capabilities.history = true;
    status
}

fn registry_list(
    s: &Shared,
    c: &mut Connection,
    id: u64,
    query: &request::RegistryList,
) -> Result<(), ViewError> {
    let writer = s
        .writer
        .as_ref()
        .ok_or_else(|| error(ErrorKind::Unavailable, "registry owner unavailable"))?;
    if query.session != s.session {
        return Err(error(ErrorKind::StaleView, "registry session mismatch"));
    }
    let prefix = format!(
        "{}:",
        serde_json::to_string(&s.session)
            .map_err(|_| error(ErrorKind::Internal, "cannot encode registry session"))?
    );
    let start = query.cursor.as_ref().map_or(Ok(0), |cursor| {
        cursor
            .0
            .strip_prefix(&prefix)
            .and_then(|index| index.parse::<usize>().ok())
            .ok_or_else(|| error(ErrorKind::InvalidParams, "registry cursor binding mismatch"))
    })?;
    let total = writer.registry().commands().count();
    if start > total {
        return Err(error(
            ErrorKind::InvalidParams,
            "registry cursor exceeds command count",
        ));
    }
    let mut count = (total - start).min(query.limit as usize);
    loop {
        let data = super::commands::RegistryPage {
            session: s.session,
            registry: writer.registry(),
            start,
            count,
            next: (start + count < total)
                .then(|| request::Cursor(format!("{prefix}{}", start + count))),
        };
        match wire::success(s, c, id, &data, None) {
            Ok(output) => return publish(c, output),
            Err(failure) if failure.kind == ErrorKind::ResourceExhausted && count > 1 => {
                count -= 1;
            }
            Err(failure) => return Err(failure),
        }
    }
}
fn registry_describe(
    s: &Shared,
    c: &mut Connection,
    id: u64,
    query: &request::RegistryDescribe,
) -> Result<(), ViewError> {
    let writer = s
        .writer
        .as_ref()
        .ok_or_else(|| error(ErrorKind::Unavailable, "registry owner unavailable"))?;
    if query.session != s.session {
        return Err(error(ErrorKind::StaleView, "registry session mismatch"));
    }
    result(s, c, id, &writer.description(&query.registry_id)?)
}
#[allow(
    clippy::too_many_lines,
    reason = "closed method dispatch keeps control transitions serialized with admission"
)]
fn dispatch(
    s: &Shared,
    client: &Arc<Client>,
    c: &mut Connection,
    queue: &mut VecDeque<Task>,
    request: &rpc::Request<'_>,
    credit: &mut Option<ViewReservation>,
) -> Result<(), ViewError> {
    let id = request.id.0;
    if id <= c.last_id {
        return unadmitted_error(
            s,
            c,
            id,
            error(
                ErrorKind::InvalidRequest,
                "request IDs must be strictly increasing",
            ),
        );
    }
    c.last_id = id;
    let control = request.method == "cancel_query" || request.method == "cancel_command";
    let used = c.active.iter().filter(|a| a.control == control).count();
    if (control && used >= s.config.cancel_requests)
        || (!control && used as u64 >= s.limits.requests_per_client)
    {
        return unadmitted_error(s, c, id, exhausted("per-client request limit reached"));
    }
    let deadline = now()
        .checked_add(Duration::from_millis(s.limits.query_soft_deadline_ms))
        .ok_or_else(|| exhausted("query deadline overflow"))?;
    c.active.push(Active {
        id,
        job: Job::new(None),
        deadline,
        ready: false,
        deadline_expired: false,
        control,
        work: if matches!(request.method.as_ref(), "command_request" | "undo" | "redo") {
            ActiveWork::Command
        } else {
            ActiveWork::Query
        },
        ticket: None,
    });
    if !c.hello && request.method != "hello" {
        return respond_error(
            s,
            c,
            id,
            error(ErrorKind::InvalidRequest, "first request must be hello"),
        );
    }
    let control = (|| -> Result<bool, ViewError> {
        match request.method.as_ref() {
            "hello" => {
                let _: request::Hello = params(request, s)?;
                if c.hello {
                    return Err(error(ErrorKind::InvalidRequest, "hello already completed"));
                }
                let key = if let Some(writer) = &s.writer {
                    writer.status().key
                } else {
                    match accepted_lease(s, client, c) {
                        Ok(lease) => {
                            s.catalog.release(lease.id)?;
                            c.leases.retain(|held| held.id != lease.id);
                            Some(lease.key)
                        }
                        Err(e) if e.kind == ErrorKind::Unavailable => None,
                        Err(e) => return Err(e),
                    }
                };
                c.hello = true;
                result(
                    s,
                    c,
                    id,
                    &response::HelloResponse {
                        version: request::Version::CURRENT,
                        status: s.writer.as_ref().map_or_else(
                            || readonly_status(s.session, key),
                            crate::command_session::WriterHandle::status,
                        ),
                        limits: s.limits.clone(),
                        timing: sc_view::timing::TimingCapability {
                            configuration: s.timing,
                            positive_analysis: false,
                        },
                    },
                )?;
            }
            "acquire_latest" => {
                let _: request::AcquireLatest = params(request, s)?;
                let lease = accepted_lease(s, client, c)?;
                if let Err(error) = result(
                    s,
                    c,
                    id,
                    &response::Lease {
                        lease: lease.id,
                        key: lease.key,
                        idle_ms: s.limits.lease_idle_ms,
                    },
                ) {
                    // A lease whose response cannot be published is never disclosed.
                    let _ = s.catalog.release(lease.id);
                    c.leases.retain(|held| held.id != lease.id);
                    return Err(error);
                }
            }
            "renew_lease" => {
                let q: request::RenewLease = params(request, s)?;
                owned(c, q.lease, q.key)?;
                s.catalog.get(q.lease, q.key)?;
                s.catalog.renew(q.lease)?;
                result(s, c, id, &())?;
            }
            "release_lease" => {
                let q: request::ReleaseLease = params(request, s)?;
                owned(c, q.lease, q.key)?;
                s.catalog.get(q.lease, q.key)?;
                s.catalog.release(q.lease)?;
                c.leases.retain(|held| held.id != q.lease);
                result(s, c, id, &())?;
            }
            "cancel_query" => {
                let q: request::CancelQuery = params(request, s)?;
                let cancelled = c.active.iter().find(|a| {
                    a.id == q.request.0 && a.id != id && !a.ready && a.work == ActiveWork::Query
                });
                if let Some(active) = cancelled {
                    active.job.cancel();
                }
                let found = cancelled.is_some();
                result(s, c, id, &found)?;
            }
            "session_status" => {
                let _: request::SessionStatus = params(request, s)?;
                let status = s.writer.as_ref().map_or_else(
                    || readonly_status(s.session, None),
                    crate::command_session::WriterHandle::status,
                );
                result(s, c, id, &status)?;
            }
            "cancel_command" => {
                let q: request::CancelCommand = params(request, s)?;
                let state = s
                    .writer
                    .as_ref()
                    .map_or(response::CancelCommandState::NotFound, |writer| {
                        writer.cancel(client.id, q.request)
                    });
                result(s, c, id, &response::CancelCommandResponse { state })?;
            }
            "command_request" | "undo" | "redo" => {
                if s.writer.is_none() {
                    return Err(error(ErrorKind::ReadOnly, "server is read-only"));
                }
            }
            "registry_list" => {
                let q: request::RegistryList = params(request, s)?;
                registry_list(s, c, id, &q)?;
            }
            "registry_describe" => {
                let q: request::RegistryDescribe = params(request, s)?;
                registry_describe(s, c, id, &q)?;
            }
            "subscribe" => {
                return Err(error(ErrorKind::Unavailable, "method is unavailable"));
            }
            "tile_query" | "properties_query" | "hierarchy_query" | "search_query"
            | "net_query" | "timing_query" | "observations_query" | "history_query" => {
                return Ok(false);
            }
            _ => return Err(error(ErrorKind::MethodNotFound, "unknown method")),
        }
        Ok(true)
    })();
    match control {
        Ok(true) => return Ok(()),
        Err(e) => return respond_error(s, c, id, e),
        Ok(false) => {}
    }
    let query = (|| {
        Ok(match request.method.as_ref() {
            "tile_query" => Query::Tile(params(request, s)?),
            "properties_query" => Query::Properties(params(request, s)?),
            "hierarchy_query" => Query::Hierarchy(params(request, s)?),
            "search_query" => Query::Search(params(request, s)?),
            "timing_query" => Query::Timing(params(request, s)?),
            "history_query" => Query::History(params(request, s)?),
            "observations_query" => Query::Observations(params(request, s)?),
            _ => Query::Net(params(request, s)?),
        })
    })();
    let query = match query {
        Ok(query) => query,
        Err(e) => return respond_error(s, c, id, e),
    };
    let validation = if let Some((lease, key)) = query.lease() {
        owned(c, lease, key).and_then(|()| s.catalog.get(lease, key).map(|_| ()))
    } else {
        observation_reader(s, &query).map(|_| ())
    };
    if let Err(e) = validation {
        return respond_error(s, c, id, e);
    }
    if queue.len() as u64 >= s.limits.query_queue {
        return respond_error(s, c, id, exhausted("global query queue limit reached"));
    }
    queue.push_back(Task {
        client: Arc::clone(client),
        id,
        query,
        _credit: credit
            .take()
            .ok_or_else(|| error(ErrorKind::Internal, "request credit invariant"))?,
    });
    s.changed.notify_all();
    Ok(())
}
fn worker(s: &Shared) {
    loop {
        let task = {
            let mut state = lock(&s.state);
            loop {
                if s.closed.load(Ordering::Acquire) {
                    return;
                }
                if let Some(task) = state.queue.pop_front() {
                    break task;
                }
                state = s
                    .changed
                    .wait(state)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
            }
        };
        execute(s, &task);
    }
}
fn cancelled(active: &mut Active) -> Option<ViewError> {
    if now() >= active.deadline {
        active.deadline_expired = true;
        active.job.cancel();
    }
    if active.job.is_cancelled() {
        Some(error(
            ErrorKind::Cancelled,
            if active.deadline_expired {
                "query deadline expired"
            } else {
                "view query cancelled"
            },
        ))
    } else {
        None
    }
}
fn execute(s: &Shared, task: &Task) {
    if let Some(job) = prepare_query(s, task) {
        run_query(s, task, &job);
    }
}
fn prepare_query(s: &Shared, task: &Task) -> Option<Job> {
    let mut c = lock(&task.client.state);
    if c.closed {
        return None;
    }
    let active = c.active.iter_mut().find(|a| a.id == task.id)?;
    if let Some(e) = cancelled(active) {
        if respond_error(s, &mut c, task.id, e).is_err() {
            c.closed = true;
        }
        drop(c);
        external_changed(s);
        return None;
    }
    let job = active.job.clone();
    let validation = if let Some((lease, key)) = task.query.lease() {
        owned(&c, lease, key).and_then(|()| s.catalog.get(lease, key).map(|_| ()))
    } else {
        observation_reader(s, &task.query).map(|_| ())
    };
    if let Err(e) = validation {
        if respond_error(s, &mut c, task.id, e).is_err() {
            c.closed = true;
        }
        drop(c);
        external_changed(s);
        return None;
    }
    Some(job)
}
fn run_query(s: &Shared, task: &Task, job: &Job) {
    let output = (|| match &task.query {
        Query::Observations(q) => {
            let reader = observation_reader(s, &task.query)?;
            let mut data = reader.query(q, &s.limits, job)?;
            complete(s, task, |c| {
                loop {
                    match wire::success(s, c, task.id, &data, Some(job)) {
                        Err(e)
                            if e.kind == ErrorKind::ResourceExhausted
                                && e.message == "encoded response exceeds byte limit"
                                && data.shorten() => {}
                        result => break result,
                    }
                }
            })
        }
        Query::Properties(q) => {
            let data = super::properties::query(&s.catalog, q, &s.limits, job)?;
            encode_query(s, task, job, &*data)
        }
        Query::Hierarchy(q) => {
            let data = super::hierarchy::query(&s.catalog, q, &s.limits, job)?;
            encode_query(s, task, job, &*data)
        }
        Query::Search(q) => {
            let data = super::search::query(&s.catalog, q, &s.limits, job)?;
            encode_query(s, task, job, &*data)
        }
        Query::Net(q) => {
            let data = super::connectivity::query(&s.catalog, q, &s.limits, job)?;
            encode_query(s, task, job, &*data)
        }
        Query::Timing(q) => {
            let data = super::timing::query(&s.catalog, q, s.timing, &s.limits, job)?;
            encode_query(s, task, job, &*data)
        }
        Query::History(q) => {
            let data = super::history::query(&s.catalog, q, &s.limits, job)?;
            encode_query(s, task, job, &*data)
        }
        Query::Tile(q) => {
            let data = if q.layers == [request::LayerKind::Die] {
                super::scene::SceneIndex::die_tile(&s.catalog, q, &s.limits, job)?
            } else {
                let index = s.catalog.scene(q.lease, q.key, &s.limits, job)?;
                index.tile(&s.catalog, q, &s.limits, job)?
            };
            complete(s, task, |c| wire::tile(s, c, task.id, &data, job))
        }
    })();
    if let Err(e) = output
        && complete(s, task, |c| wire::failure(s, c, task.id, e, None)).is_err()
    {
        lock(&task.client.state).closed = true;
        external_changed(s);
    }
}
fn complete(
    s: &Shared,
    task: &Task,
    encode: impl FnOnce(&wire::Context) -> Result<Output, ViewError>,
) -> Result<(), ViewError> {
    let (context, before) = {
        let mut c = lock(&task.client.state);
        if c.closed {
            return Ok(());
        }
        let Some(index) = c.active.iter().position(|a| a.id == task.id && !a.ready) else {
            return Ok(());
        };
        let before = cancelled(&mut c.active[index]);
        (wire::Context::new(&c, task.id), before)
    };
    // Counting, output admission, serialization and scratch run without the
    // connection lock. Independent RAII claims include currently encoding bytes.
    let output = if let Some(e) = before {
        wire::failure(s, &context, task.id, e, None)
    } else {
        encode(&context)
    };
    let mut c = lock(&task.client.state);
    if c.closed {
        return Ok(());
    }
    let Some(index) = c.active.iter().position(|a| a.id == task.id && !a.ready) else {
        return Ok(());
    };
    let after = cancelled(&mut c.active[index]);
    let output = if let Some(e) = after {
        drop(c);
        drop(output);
        let cancelled = wire::failure(s, &context, task.id, e, None)?;
        c = lock(&task.client.state);
        if c.closed {
            return Ok(());
        }
        // Cancellation is terminal. No success can race this final locked
        // publication, including a cancel admitted while encoding the error.
        cancelled
    } else {
        output?
    };
    publish(&mut c, output)?;
    drop(c);
    external_changed(s);
    Ok(())
}
fn encode_query<T: serde::Serialize>(
    s: &Shared,
    task: &Task,
    job: &Job,
    data: &T,
) -> Result<(), ViewError> {
    complete(s, task, |c| wire::success(s, c, task.id, data, Some(job)))
}
