//! Bounded read-only serving over caller-supplied local streams.
//!
//! One nonblocking I/O scheduler owns socket progress and deadline scans. Separate
//! workers own query execution. No server path calls or cancels an engine job.
mod output;
#[cfg(test)]
mod tests;
mod wire;

use super::{ClientId, Lease, ViewCatalog, ViewReservation};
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

struct Active {
    id: u64,
    job: Job,
    deadline: Instant,
    ready: bool,
    deadline_expired: bool,
    control: bool,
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
struct Output {
    bytes: Vec<u8>,
    written: usize,
    id: u64,
    completion: bool,
    _claim: output::Claim,
}
struct Connection {
    socket: UnixStream,
    input: Input,
    hello: bool,
    last_id: u64,
    lease: Option<Lease>,
    active: Vec<Active>,
    output: VecDeque<Output>,
    output_bytes: usize,
    output_budget: Arc<output::Budget>,
    closed: bool,
}
struct Client {
    id: ClientId,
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
    Tile(request::TileQuery),
    Properties(request::PropertiesQuery),
    Hierarchy(request::HierarchyQuery),
    Search(request::SearchQuery),
    Net(request::NetQuery),
    Timing(request::TimingQuery),
}
impl Query {
    fn lease(&self) -> (LeaseId, ViewKey) {
        match self {
            Self::Tile(q) => (q.lease, q.key),
            Self::Properties(q) => (q.lease, q.key),
            Self::Hierarchy(q) => (q.lease, q.key),
            Self::Search(q) => (q.lease, q.key),
            Self::Net(q) => (q.lease, q.key),
            Self::Timing(q) => (q.lease, q.key),
        }
    }
}
struct State {
    clients: Vec<Arc<Client>>,
    queue: VecDeque<Task>,
}
struct Shared {
    state: Mutex<State>,
    changed: Condvar,
    closed: AtomicBool,
    catalog: Arc<ViewCatalog>,
    session: SessionId,
    limits: Limits,
    config: ServerConfig,
    timing: Option<sc_view::timing::Digest32>,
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
        limits.validate_config()?;
        if !catalog.matches_configuration(timing) {
            return Err(error(
                ErrorKind::InvalidParams,
                "server analysis configuration does not match frozen publication configuration",
            ));
        }
        output::control_bytes(&limits, config.cancel_requests)?;
        if !catalog.matches_policy(&limits) {
            return Err(error(
                ErrorKind::InvalidParams,
                "server budget or lease policy does not match catalog",
            ));
        }
        if limits.lease_per_client != 1
            || config.poll_interval.is_zero()
            || config.poll_interval > Duration::from_millis(limits.query_soft_deadline_ms)
        {
            return Err(error(
                ErrorKind::InvalidParams,
                "server requires one lease per client and a positive poll interval no longer than the query deadline",
            ));
        }
        let connections = capacity(limits.connections)?;
        let queue_capacity = capacity(limits.query_queue)?;
        let workers = capacity(limits.query_workers)?;
        let count = workers
            .checked_add(1)
            .ok_or_else(|| exhausted("server thread count overflow"))?;
        let fixed = connections
            .checked_mul(std::mem::size_of::<Arc<Client>>())
            .and_then(|n| n.checked_add(queue_capacity.checked_mul(std::mem::size_of::<Task>())?))
            .and_then(|n| n.checked_add(count.checked_mul(std::mem::size_of::<JoinHandle<()>>())?))
            .and_then(|n| {
                n.checked_add(std::mem::size_of::<Shared>() + std::mem::size_of::<Self>() + 64)
            })
            .and_then(|n| n.checked_add(super::publication::synchronization_bytes(1)?))
            .ok_or_else(|| exhausted("server bookkeeping size overflow"))?;
        let credit = catalog.budget().reserve(fixed)?;
        let clients = vector(connections)?;
        let mut queue = VecDeque::new();
        queue
            .try_reserve_exact(queue_capacity)
            .map_err(|_| exhausted("cannot allocate query queue"))?;
        let shared = Arc::new(Shared {
            state: Mutex::new(State { clients, queue }),
            changed: Condvar::new(),
            closed: AtomicBool::new(false),
            catalog,
            session,
            limits,
            config,
            timing: timing.map(super::timing_config::ResolvedTimingConfig::digest),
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
                shared.closed.store(true, Ordering::Release);
                shared.changed.notify_all();
                for handle in threads {
                    let _ = handle.join();
                }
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
        let s = &self.shared;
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
        let mut output = VecDeque::new();
        output
            .try_reserve_exact(output_slots)
            .map_err(|_| exhausted("cannot allocate output queue"))?;
        let output_budget = output::Budget::new(s)?;
        let id = s.catalog.allocate_client()?;
        state.clients.push(Arc::new(Client {
            id,
            state: Mutex::new(Connection {
                socket,
                input: Input::new(),
                hello: false,
                last_id: 0,
                lease: None,
                active,
                output,
                output_bytes: 0,
                output_budget,
                closed: false,
            }),
            _credit: credit,
        }));
        s.changed.notify_all();
        Ok(())
    }
    /// Request nonblocking shutdown. The scheduler interrupts all owned streams.
    pub fn shutdown(&self) {
        self.shared.closed.store(true, Ordering::Release);
        self.shared.changed.notify_all();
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
        } else {
            Ok(())
        }
    }
}
impl Drop for ReadOnlyServer {
    fn drop(&mut self) {
        self.shutdown();
    }
}
fn owned(c: &Connection, lease: LeaseId, key: ViewKey) -> Result<(), ViewError> {
    let current = c
        .lease
        .filter(|current| current.id == lease)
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
    c.closed = true;
    c.output_budget.closed.store(true, Ordering::Release);
    for active in &c.active {
        active.job.cancel();
    }
    c.output.clear();
    c.output_bytes = 0;
    c.lease = None;
    c.input = Input::new();
    let _ = c.socket.shutdown(Shutdown::Both);
    s.catalog.disconnect(client.id);
}
fn scheduler(s: &Shared) {
    let mut state = lock(&s.state);
    loop {
        let closed = s.closed.load(Ordering::Acquire);
        let State { clients, queue, .. } = &mut *state;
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
                if !active.ready && at >= active.deadline {
                    active.deadline_expired = true;
                    active.job.cancel();
                }
            }
            if progress(s, client, &mut c, queue).is_err() {
                disconnect(s, client, &mut c);
                return false;
            }
            true
        });
        if closed && state.clients.is_empty() {
            state.queue.clear();
            s.changed.notify_all();
            return;
        }
        s.changed.notify_all();
        state = s
            .changed
            .wait_timeout(state, s.config.poll_interval)
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .0;
    }
}
fn progress(
    s: &Shared,
    client: &Arc<Client>,
    c: &mut Connection,
    queue: &mut VecDeque<Task>,
) -> Result<(), ViewError> {
    // At most one bounded read and write per client per scheduler pass.
    if let Some(front) = c.output.front_mut() {
        match c.socket.write(&front.bytes[front.written..]) {
            Ok(0) => return Err(error(ErrorKind::Unavailable, "stream closed during output")),
            Ok(n) => front.written += n,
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
        match c.socket.read(&mut input.header[input.have..]) {
            Ok(0) => return Err(error(ErrorKind::Parse, "EOF in stream")),
            Ok(n) => input.have += n,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(()),
            Err(_) => return Err(error(ErrorKind::Unavailable, "stream input failed")),
        }
        if input.have < HEADER_BYTES {
            return Ok(());
        }
        let boundary = FrameHeader::decode(&input.header, &s.limits)?;
        if boundary.kind != FrameKind::Json {
            return Err(error(
                ErrorKind::InvalidRequest,
                "client tile frames are unsupported",
            ));
        }
        // Payload, serde's bounded temporary strings, and typed request strings may
        // coexist. Eight input lengths cover these copies; no Value tree is built.
        let charge = boundary
            .payload_bytes
            .checked_mul(8)
            .and_then(|n| n.checked_add(4096))
            .ok_or_else(|| exhausted("request scratch size overflow"))?;
        input.credit = Some(s.catalog.budget().reserve(charge)?);
        input.payload = vector(boundary.payload_bytes)?;
        input.payload.resize(boundary.payload_bytes, 0);
        input.boundary = Some(boundary);
    }
    if input.read < input.payload.len() {
        match c.socket.read(&mut input.payload[input.read..]) {
            Ok(0) => return Err(error(ErrorKind::Parse, "truncated frame at EOF")),
            Ok(n) => input.read += n,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(()),
            Err(_) => return Err(error(ErrorKind::Unavailable, "stream input failed")),
        }
        if input.read < input.payload.len() {
            return Ok(());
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
    let lease = s.catalog.acquire_latest(client.id)?;
    if lease.key.session != s.session {
        s.catalog.release(lease.id)?;
        return Err(error(
            ErrorKind::StaleView,
            "catalog session does not match server session",
        ));
    }
    c.lease = Some(lease);
    Ok(lease)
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
    let control = request.method == "cancel_query";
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
                let key = match accepted_lease(s, client, c) {
                    Ok(lease) => {
                        s.catalog.release(lease.id)?;
                        c.lease = None;
                        Some(lease.key)
                    }
                    Err(e) if e.kind == ErrorKind::Unavailable => None,
                    Err(e) => return Err(e),
                };
                c.hello = true;
                result(
                    s,
                    c,
                    id,
                    &response::HelloResponse {
                        version: request::Version::CURRENT,
                        session: s.session,
                        key,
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
                result(
                    s,
                    c,
                    id,
                    &response::Lease {
                        lease: lease.id,
                        key: lease.key,
                        idle_ms: s.limits.lease_idle_ms,
                    },
                )?;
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
                c.lease = None;
                result(s, c, id, &())?;
            }
            "cancel_query" => {
                let q: request::CancelQuery = params(request, s)?;
                let cancelled = c
                    .active
                    .iter()
                    .find(|a| a.id == q.request.0 && a.id != id && !a.ready);
                if let Some(active) = cancelled {
                    active.job.cancel();
                }
                let found = cancelled.is_some();
                result(s, c, id, &found)?;
            }
            "command_request" | "undo" | "redo" => {
                return Err(error(ErrorKind::ReadOnly, "server is read-only"));
            }
            "history_query" | "subscribe" => {
                return Err(error(ErrorKind::Unavailable, "method is unavailable"));
            }
            "tile_query" | "properties_query" | "hierarchy_query" | "search_query"
            | "net_query" | "timing_query" => return Ok(false),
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
            _ => Query::Net(params(request, s)?),
        })
    })();
    let query = match query {
        Ok(query) => query,
        Err(e) => return respond_error(s, c, id, e),
    };
    let (lease, key) = query.lease();
    if let Err(e) = owned(c, lease, key).and_then(|()| s.catalog.get(lease, key).map(|_| ())) {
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
        return None;
    }
    let job = active.job.clone();
    let (lease, key) = task.query.lease();
    if let Err(e) = owned(&c, lease, key).and_then(|()| s.catalog.get(lease, key).map(|_| ())) {
        if respond_error(s, &mut c, task.id, e).is_err() {
            c.closed = true;
        }
        return None;
    }
    Some(job)
}
fn run_query(s: &Shared, task: &Task, job: &Job) {
    let output = (|| match &task.query {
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
        Query::Tile(q) => {
            let index = super::SceneIndex::build(&s.catalog, q.lease, q.key, &s.limits, job)?;
            let data = index.tile(&s.catalog, q, &s.limits, job)?;
            complete(s, task, |c| wire::tile(s, c, task.id, &data, job))
        }
    })();
    if let Err(e) = output
        && complete(s, task, |c| wire::failure(s, c, task.id, e, None)).is_err()
    {
        lock(&task.client.state).closed = true;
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
