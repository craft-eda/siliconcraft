//! Bounded asynchronous local checkpoint client.
#![allow(
    clippy::disallowed_methods,
    reason = "transport deadlines and worker lifetime are runtime state, outside design results"
)]
mod decode;
mod worker;
use crate::{
    RequestId, Validate, ViewKey,
    cache::{Budget, ReplyCache, ReplyHandle, Stamp},
    error::{ErrorKind, ViewError},
    limits::Limits,
    request::Request,
    response::{
        HelloResponse, Lease, NetPage, PropertyPage, QueryResult, RawCommandResponse,
        SelectionObject, TileMetadata,
    },
    tile::Tile,
};
pub use decode::{DecodedResponse, ResponseDecoder};
/// An asynchronous failure retains its exact typed fields and byte credit.
pub type ClientError = ReplyHandle<ViewError>;
use std::{
    collections::{BTreeMap, VecDeque},
    ops::Deref,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{Receiver, TryRecvError},
    },
    time::{Duration, Instant},
};

/// Complete correlated metadata and geometry. No partial tile escapes the decoder.
#[derive(Debug)]
pub struct TileReply {
    pub metadata: ReplyHandle<QueryResult<TileMetadata>>,
    pub tile: Tile,
}
impl Deref for TileReply {
    type Target = Tile;
    fn deref(&self) -> &Tile {
        &self.tile
    }
}
/// Existing protocol response families. Every variant owns a charged immutable handle.
#[derive(Clone, Debug)]
pub enum ViewReply {
    Hello(ReplyHandle<HelloResponse>),
    Lease(ReplyHandle<Lease>),
    Tile(ReplyHandle<TileReply>),
    Properties(ReplyHandle<QueryResult<PropertyPage>>),
    Hierarchy(ReplyHandle<QueryResult<Vec<SelectionObject>>>),
    Search(ReplyHandle<QueryResult<Vec<SelectionObject>>>),
    Net(ReplyHandle<QueryResult<NetPage>>),
    Timing(ReplyHandle<QueryResult<crate::timing::TimingView>>),
    Unit(ReplyHandle<()>),
    Cancelled(ReplyHandle<bool>),
    Command(ReplyHandle<RawCommandResponse>),
    Status(ReplyHandle<crate::response::SessionStatus>),
    RegistryList(ReplyHandle<crate::response::RegistryListResponse>),
    RegistryDescription(ReplyHandle<crate::response::RawRegistryDescription>),
    CommandCancelled(ReplyHandle<crate::response::CancelCommandResponse>),
}
impl ViewReply {
    #[must_use]
    pub fn key(&self) -> Option<ViewKey> {
        match self {
            Self::Hello(v) => v.status.key,
            Self::Lease(v) => Some(v.key),
            Self::Tile(v) => Some(v.metadata.key),
            Self::Properties(v) => Some(v.key),
            Self::Hierarchy(v) | Self::Search(v) => Some(v.key),
            Self::Net(v) => Some(v.key),
            Self::Timing(v) => Some(v.key),
            Self::Command(v) => v.key,
            Self::Status(v) => v.key,
            Self::Unit(_)
            | Self::Cancelled(_)
            | Self::RegistryList(_)
            | Self::RegistryDescription(_)
            | Self::CommandCancelled(_) => None,
        }
    }
    fn stamp(&self) -> Stamp {
        match self {
            Self::Hello(v) => v.stamp(),
            Self::Lease(v) => v.stamp(),
            Self::Tile(v) => v.stamp(),
            Self::Properties(v) => v.stamp(),
            Self::Hierarchy(v) | Self::Search(v) => v.stamp(),
            Self::Net(v) => v.stamp(),
            Self::Timing(v) => v.stamp(),
            Self::Unit(v) => v.stamp(),
            Self::Cancelled(v) => v.stamp(),
            Self::Command(v) => v.stamp(),
            Self::Status(v) => v.stamp(),
            Self::RegistryList(v) => v.stamp(),
            Self::RegistryDescription(v) => v.stamp(),
            Self::CommandCancelled(v) => v.stamp(),
        }
    }
}
#[derive(Clone, Debug)]
pub struct LocalTarget {
    pub executable: PathBuf,
    pub run: PathBuf,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DisplayRequest {
    pub generation: u64,
    pub key: ViewKey,
}
#[derive(Debug)]
pub enum ClientEvent {
    Response {
        request: RequestId,
        reply: Result<ViewReply, ClientError>,
    },
    Disconnected(ClientError),
}
#[derive(Clone, Copy)]
enum RequestScope {
    Display,
    Session,
    Engine,
}
impl RequestScope {
    fn of(request: &Request) -> Self {
        if matches!(request, Request::CommandRequest(_)) {
            Self::Engine
        } else if decode::request_key(request).is_some() {
            Self::Display
        } else {
            Self::Session
        }
    }
}
struct Pending {
    cancelled: Arc<AtomicBool>,
    tile: bool,
    prefetch: bool,
    release: bool,
    scope: RequestScope,
}
pub(super) struct Command {
    id: RequestId,
    expectation: decode::Expectation,
    wire: Vec<u8>,
    response_budget: Option<Arc<Budget>>,
    stamp: Stamp,
    cancelled: Arc<AtomicBool>,
    credit: crate::cache::Credit,
}
pub(super) struct Queue {
    next: u64,
    commands: VecDeque<Command>,
}
pub(super) struct Shared {
    stop: AtomicBool,
    queue: Mutex<Queue>,
    started: Instant,
    renewed_lease: AtomicU64,
    renewed_until: AtomicU64,
    expired_lease: AtomicU64,
    renewal_active: AtomicBool,
    terminal: Arc<crate::cache::Credit>,
    _bookkeeping: Option<crate::cache::Credit>,
}
static CONNECTIONS: AtomicU64 = AtomicU64::new(1);
/// Caller state performs bounded bookkeeping and nonblocking queue operations only.
pub struct Client {
    worker: Option<std::thread::JoinHandle<()>>,
    events: Receiver<ClientEvent>,
    shared: Arc<Shared>,
    budget: Arc<Budget>,
    limits: Limits,
    pending: BTreeMap<RequestId, Pending>,
    cache: ReplyCache,
    connection: u64,
    generation: u64,
    display: Option<(Lease, Instant)>,
    ready: bool,
    closed: bool,
}
/// Explicit completion handle for an owned local proxy worker.
/// Dropping this handle does not wait. Call `finish` only outside an active UI loop.
pub struct ClientShutdown {
    shared: Arc<Shared>,
    worker: std::thread::JoinHandle<()>,
}
impl ClientShutdown {
    /// Request shutdown and wait until the worker has reaped its child.
    /// # Errors
    /// Reports a worker panic. Child cleanup failures are reported on stderr.
    pub fn finish(self) -> Result<(), String> {
        self.shared.stop.store(true, Ordering::Release);
        self.worker
            .join()
            .map_err(|_| "local client worker panicked".to_string())
    }
}
impl Client {
    /// Transfer completion ownership without waiting or doing I/O.
    /// The owner must call `finish` outside the active UI loop, even on unwind.
    /// Returns `None` if completion ownership has already been transferred.
    #[must_use]
    pub fn take_shutdown(&mut self) -> Option<ClientShutdown> {
        self.worker.take().map(|worker| ClientShutdown {
            shared: self.shared.clone(),
            worker,
        })
    }
    /// Schedules spawn and handshake on one worker. Initial hello uses request 1.
    /// # Errors
    /// Rejects invalid limits, empty target paths, or a worker startup failure.
    pub fn connect_local(target: LocalTarget, limits: Limits) -> Result<Self, ViewError> {
        limits.validate_config()?;
        if target.executable.as_os_str().is_empty() || target.run.as_os_str().is_empty() {
            return Err(crate::invalid(
                "local executable and run paths must be nonempty",
            ));
        }
        let capacity = usize::try_from(limits.requests_per_client)
            .map_err(|_| crate::invalid("requests_per_client exceeds platform capacity"))?;
        let budget = Budget::new(limits.cache_bytes);
        let bookkeeping = limits
            .requests_per_client
            .checked_add(1)
            .and_then(|n| n.checked_mul(limits.string_bytes.checked_mul(4)?.checked_add(4096)?))
            .and_then(|n| n.checked_add(4096))
            .ok_or_else(|| crate::invalid("client bookkeeping allowance overflow"))?;
        let bookkeeping = budget.reserve(bookkeeping)?;
        let terminal =
            Arc::new(budget.reserve(limits.string_bytes.saturating_mul(4).saturating_add(8192))?);
        let (tx, events) = std::sync::mpsc::sync_channel(capacity.saturating_add(1));
        let shared = Arc::new(Shared {
            stop: AtomicBool::new(false),
            queue: Mutex::new(Queue {
                next: 2,
                commands: VecDeque::new(),
            }),
            started: Instant::now(),
            renewed_lease: AtomicU64::new(0),
            renewed_until: AtomicU64::new(0),
            expired_lease: AtomicU64::new(0),
            renewal_active: AtomicBool::new(false),
            terminal,
            _bookkeeping: Some(bookkeeping),
        });
        let connection = next_connection(&CONNECTIONS)?;
        let worker_shared = shared.clone();
        let worker_limits = limits.clone();
        let worker_budget = budget.clone();
        let worker = std::thread::Builder::new()
            .name("view-local-client".into())
            .spawn(move || {
                worker::run(
                    &target,
                    worker_limits,
                    &worker_budget,
                    connection,
                    &worker_shared,
                    &tx,
                );
            })
            .map_err(|e| {
                ViewError::new(
                    ErrorKind::Unavailable,
                    format!("cannot start local client worker: {e}"),
                )
            })?;
        Ok(Self {
            worker: Some(worker),
            events,
            shared,
            budget,
            limits,
            pending: BTreeMap::new(),
            cache: ReplyCache::new(),
            connection,
            generation: 0,
            display: None,
            ready: false,
            closed: false,
        })
    }
    /// # Errors
    /// Refuses pre-handshake, expired, invalid or over-budget requests immediately.
    pub fn submit(&mut self, request: &Request) -> Result<RequestId, ViewError> {
        self.submit_class(request, false)
    }
    /// Marks tile work as speculative, under the separate prefetch cap.
    /// # Errors
    /// Same admission errors as `submit`; only tile queries may be prefetched.
    pub fn prefetch(&mut self, request: &Request) -> Result<RequestId, ViewError> {
        if !matches!(request, Request::TileQuery(_)) {
            return Err(crate::invalid("prefetch requires tile_query"));
        }
        self.submit_class(request, true)
    }
    fn submit_class(&mut self, request: &Request, prefetch: bool) -> Result<RequestId, ViewError> {
        if self.display.is_some() && !self.lease_valid() {
            self.cache.clear();
        }
        if self.closed || !self.ready {
            return Err(ViewError::new(
                ErrorKind::Unavailable,
                "local client handshake is not ready",
            ));
        }
        if matches!(request, Request::Hello(_)) {
            return Err(crate::invalid("client owns hello handshake"));
        }
        let bytes = request_bytes(request, self.limits.json_bytes.saturating_sub(96))?;
        request.validate(&self.limits)?;
        let tile = matches!(request, Request::TileQuery(_));
        if (self.pending.len() as u64).saturating_add(u64::from(
            self.shared.renewal_active.load(Ordering::Acquire),
        )) >= self.limits.requests_per_client
            || (tile
                && self.pending.values().filter(|p| p.tile).count() as u64
                    >= self.limits.tile_requests)
            || (prefetch
                && self.pending.values().filter(|p| p.prefetch).count() as u64
                    >= self.limits.prefetch_requests)
        {
            return Err(ViewError::new(
                ErrorKind::ResourceExhausted,
                "client in-flight request limit reached",
            ));
        }
        if let Some(key) = decode::request_key(request) {
            let Some((lease, _)) = &self.display else {
                return Err(
                    ViewError::new(ErrorKind::LeaseExpired, "no displayed lease").with_key(key),
                );
            };
            if !self.lease_valid() {
                return Err(
                    ViewError::new(ErrorKind::LeaseExpired, "displayed lease expired")
                        .with_key(key),
                );
            }
            if key != lease.key {
                return Err(ViewError::new(
                    ErrorKind::StaleView,
                    "request does not match displayed lease",
                )
                .with_key(key));
            }
        }
        let credit = self.reserve_request(bytes, request)?;
        let mut queue = self
            .shared
            .queue
            .try_lock()
            .map_err(|_| ViewError::new(ErrorKind::Busy, "client command admission is busy"))?;
        if queue.commands.len() as u64 >= self.limits.requests_per_client
            || (self.pending.len() as u64).saturating_add(u64::from(
                self.shared.renewal_active.load(Ordering::Acquire),
            )) >= self.limits.requests_per_client
        {
            return Err(ViewError::new(
                ErrorKind::ResourceExhausted,
                "client command queue is full",
            ));
        }
        let id = RequestId(queue.next);
        let wire = worker::encode_request(id, request, &self.limits)?;
        queue.next = queue
            .next
            .checked_add(1)
            .ok_or_else(|| ViewError::new(ErrorKind::ResourceExhausted, "request IDs exhausted"))?;
        let cancelled = Arc::new(AtomicBool::new(false));
        let release = matches!(request, Request::ReleaseLease(_));
        let command = Command {
            id,
            expectation: decode::Expectation::from_request(request),
            wire,
            response_budget: None,
            stamp: Stamp {
                connection: self.connection,
                generation: self.generation,
                request: id.0,
            },
            cancelled: cancelled.clone(),
            credit,
        };
        queue.commands.push_back(command);
        self.pending.insert(
            id,
            Pending {
                cancelled,
                tile,
                prefetch,
                release,
                scope: RequestScope::of(request),
            },
        );
        Ok(id)
    }
    fn reserve_request(
        &mut self,
        bytes: u64,
        request: &Request,
    ) -> Result<crate::cache::Credit, ViewError> {
        // The framed request and its construction scratch retain their full allowance.
        // A descriptor identity is separate backing, live alongside the encoded buffer.
        let identity_bytes = if let Request::RegistryDescribe(q) = request {
            q.registry_id.len() as u64
        } else {
            0
        };
        let bytes = bytes
            .saturating_mul(8)
            .saturating_add(2048)
            .saturating_add(identity_bytes);
        self.budget.reserve(bytes).or_else(|error| {
            while self.cache.evict_oldest() {
                if let Ok(credit) = self.budget.reserve(bytes) {
                    return Ok(credit);
                }
            }
            Err(error)
        })
    }
    /// Local suppression is immediate and independent of ordinary queue admission.
    pub fn cancel(&mut self, request: RequestId) {
        if let Some(p) = self.pending.get(&request) {
            p.cancelled.store(true, Ordering::Release);
        }
        self.cache.clear();
    }
    pub fn begin_view(&mut self, lease: Lease) -> DisplayRequest {
        if let Some(generation) = self.generation.checked_add(1) {
            self.generation = generation;
        } else {
            self.closed = true;
            self.ready = false;
            self.shared.stop.store(true, Ordering::Release);
        }
        for pending in self.pending.values() {
            if matches!(pending.scope, RequestScope::Display) {
                pending.cancelled.store(true, Ordering::Release);
            }
        }
        self.cache.clear();
        let display = DisplayRequest {
            generation: self.generation,
            key: lease.key,
        };
        let base = if self.shared.renewed_lease.load(Ordering::Acquire) == lease.lease.0 {
            self.shared.started.checked_add(Duration::from_millis(
                self.shared.renewed_until.load(Ordering::Acquire),
            ))
        } else {
            Instant::now().checked_add(Duration::from_millis(lease.idle_ms))
        };
        let deadline = base.unwrap_or_else(Instant::now);
        self.display = Some((lease, deadline));
        display
    }
    fn lease_valid(&self) -> bool {
        self.display.as_ref().is_some_and(|(lease, deadline)| {
            self.shared.expired_lease.load(Ordering::Acquire) != lease.lease.0
                && (Instant::now() < *deadline
                    || (self.shared.renewed_lease.load(Ordering::Acquire) == lease.lease.0
                        && self.shared.started.elapsed().as_millis()
                            < u128::from(self.shared.renewed_until.load(Ordering::Acquire))))
        })
    }
    #[must_use]
    pub fn accept(&self, display: &DisplayRequest, request: RequestId, reply: &ViewReply) -> bool {
        let stamp = reply.stamp();
        !self.closed
            && self.lease_valid()
            && self
                .display
                .as_ref()
                .is_some_and(|(lease, _)| lease.key == display.key)
            && self.generation == display.generation
            && stamp
                == Stamp {
                    connection: self.connection,
                    generation: display.generation,
                    request: request.0,
                }
            && reply.key() == Some(display.key)
            && !self
                .pending
                .get(&request)
                .is_some_and(|p| p.cancelled.load(Ordering::Acquire))
    }
    /// Drains at most one bounded queue snapshot. No transport work occurs here.
    pub fn poll(&mut self) -> Vec<ClientEvent> {
        if self.display.is_some() && !self.lease_valid() {
            self.cache.clear();
        }
        let mut out = Vec::new();
        for _ in 0..self.limits.requests_per_client.saturating_add(1) {
            let event = match self.events.try_recv() {
                Ok(e) => e,
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
            };
            match &event {
                ClientEvent::Response { request, reply } => {
                    let pending = self.pending.remove(request);
                    let cancelled = pending
                        .as_ref()
                        .is_some_and(|p| p.cancelled.load(Ordering::Acquire));
                    let command = pending
                        .as_ref()
                        .is_some_and(|p| matches!(p.scope, RequestScope::Engine));
                    if pending.is_some_and(|p| p.release) && reply.is_ok() {
                        self.display = None;
                        self.cache.clear();
                    }
                    if cancelled && !command {
                        continue;
                    }
                    if let Ok(ViewReply::Hello(hello)) = reply {
                        if let Err(error) = self.limits.negotiate(&hello.limits) {
                            out.push(ClientEvent::Disconnected(terminal_error(
                                error,
                                &self.shared,
                                self.connection,
                            )));
                            self.closed = true;
                            self.shared.stop.store(true, Ordering::Release);
                            continue;
                        }
                        self.ready = true;
                    }
                    if let Ok(value) = reply
                        && value.key().is_some()
                        && value.stamp().generation == self.generation
                    {
                        self.cache.insert(*request, value.clone());
                    }
                    if let Err(error) = reply
                        && matches!(error.kind, ErrorKind::LeaseExpired | ErrorKind::StaleView)
                    {
                        self.cache.clear();
                        if error.key.is_none()
                            || self
                                .display
                                .as_ref()
                                .is_some_and(|(lease, _)| Some(lease.key) == error.key)
                        {
                            self.display = None;
                        }
                    }
                }
                ClientEvent::Disconnected(_) => {
                    self.closed = true;
                    self.ready = false;
                    self.cache.clear();
                    self.display = None;
                }
            }
            out.push(event);
        }
        out
    }
    #[must_use]
    pub fn cached(&self, request: RequestId) -> Option<ViewReply> {
        if self.closed || !self.lease_valid() {
            None
        } else {
            self.cache.get(request)
        }
    }
    /// Release only this completed reply's cache ownership. Caller-held handles
    /// remain valid and charged; pending work and cancellation guards are unchanged.
    pub fn release_completed(&mut self, request: RequestId) {
        self.cache.remove(request);
    }
    #[must_use]
    pub fn retained_bytes(&self) -> u64 {
        self.budget.used()
    }
}
impl Drop for Client {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
    }
}
pub(super) fn terminal_error(error: ViewError, shared: &Shared, connection: u64) -> ClientError {
    ReplyHandle::prepaid(
        error,
        shared.terminal.clone(),
        Stamp {
            connection,
            generation: 0,
            request: 0,
        },
    )
}

fn next_connection(counter: &AtomicU64) -> Result<u64, ViewError> {
    counter
        .try_update(Ordering::AcqRel, Ordering::Acquire, |id| id.checked_add(1))
        .map_err(|_| {
            ViewError::new(
                ErrorKind::ResourceExhausted,
                "connection identities exhausted",
            )
        })
}

fn request_bytes(request: &Request, max: u64) -> Result<u64, ViewError> {
    struct Counter {
        bytes: u64,
        max: u64,
    }
    impl std::io::Write for Counter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.bytes = self
                .bytes
                .checked_add(bytes.len() as u64)
                .filter(|n| *n <= self.max)
                .ok_or_else(|| std::io::Error::other("request exceeds json_bytes"))?;
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut counter = Counter { bytes: 0, max };
    serde_json::to_writer(&mut counter, request)
        .map_err(|_| ViewError::new(ErrorKind::ResourceExhausted, "request exceeds json_bytes"))?;
    Ok(counter.bytes)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "test fixtures")]
mod tests {
    use super::*;
    use crate::{
        LeaseId, ObjectId, ObjectKind, SessionId,
        request::{AcquireLatest, PropertiesQuery},
        response::Property,
    };
    fn key() -> ViewKey {
        ViewKey {
            session: SessionId([1; 16]),
            design: 2,
            generation: 3,
            epoch: 4,
            revision: 0,
        }
    }
    fn lease(key: ViewKey) -> Lease {
        Lease {
            lease: LeaseId(7),
            key,
            idle_ms: 60000,
        }
    }
    pub(super) fn fixture(limits: Limits) -> (Client, std::sync::mpsc::SyncSender<ClientEvent>) {
        let budget = Budget::new(limits.cache_bytes);
        let terminal = Arc::new(
            budget
                .reserve(limits.string_bytes.saturating_mul(4).saturating_add(8192))
                .unwrap(),
        );
        let (tx, events) =
            std::sync::mpsc::sync_channel(usize::try_from(limits.requests_per_client + 1).unwrap());
        let shared = Arc::new(Shared {
            stop: AtomicBool::new(false),
            queue: Mutex::new(Queue {
                next: 2,
                commands: VecDeque::new(),
            }),
            started: Instant::now(),
            renewed_lease: AtomicU64::new(0),
            renewed_until: AtomicU64::new(0),
            expired_lease: AtomicU64::new(0),
            _bookkeeping: None,
            renewal_active: AtomicBool::new(false),
            terminal,
        });
        (
            Client {
                worker: None,
                events,
                shared,
                budget,
                limits,
                pending: BTreeMap::new(),
                cache: ReplyCache::new(),
                connection: 88,
                generation: 0,
                display: None,
                ready: true,
                closed: false,
            },
            tx,
        )
    }
    fn properties(key: ViewKey) -> Request {
        Request::PropertiesQuery(PropertiesQuery {
            lease: LeaseId(7),
            key,
            object: ObjectId {
                kind: ObjectKind::Instance,
                raw: 11,
            },
            limit: 8,
            cursor: None,
        })
    }
    #[test]
    fn descriptor_identity_is_admitted_alongside_wire_and_decoder_handoff() {
        let (mut client, _) = fixture(Limits::default());
        let request = Request::RegistryDescribe(crate::request::RegistryDescribe {
            session: key().session,
            registry_id: "io.write_def".into(),
        });
        let count = request_bytes(&request, client.limits.json_bytes).unwrap();
        let before = client.budget.used();
        let id = client.submit(&request).unwrap();
        let queued = count * 8 + 2048 + "io.write_def".len() as u64;
        assert_eq!(client.budget.used(), before + queued);
        let command = client
            .shared
            .queue
            .lock()
            .unwrap()
            .commands
            .pop_front()
            .unwrap();
        assert_ne!(command.wire, [] as [u8; 0]);
        let mut decoder =
            decode::ResponseDecoder::with_budget(client.limits.clone(), client.budget.clone());
        decoder
            .register(id, command.expectation, command.stamp, None)
            .unwrap();
        assert_eq!(
            client.budget.used(),
            before + queued + "io.write_def".len() as u64
        );
        drop(command.wire);
        drop(command.credit);
        assert_eq!(client.budget.used(), before + "io.write_def".len() as u64);
        drop(decoder);
        assert_eq!(client.budget.used(), before);

        let mut decoder = decode::ResponseDecoder::with_budget(
            client.limits.clone(),
            Budget::new("io.write_def".len() as u64 - 1),
        );
        let error = decoder.expect(id, &request).unwrap_err();
        assert_eq!(error.kind, ErrorKind::ResourceExhausted);
        assert!(error.message.contains("cache_bytes"));
    }
    #[test]
    fn begin_view_preserves_session_families_and_terminal_command_delivery() {
        let (mut client, tx) = fixture(Limits::default());
        let requests = [
            Request::SessionStatus(crate::request::SessionStatus {}),
            Request::RegistryList(crate::request::RegistryList {
                session: key().session,
                limit: 1,
                cursor: None,
            }),
            Request::RegistryDescribe(crate::request::RegistryDescribe {
                session: key().session,
                registry_id: "db.stats".into(),
            }),
            Request::CancelCommand(crate::request::CancelCommand {
                request: RequestId(2),
            }),
            Request::CommandRequest(crate::request::CommandRequest {
                expected: key(),
                registry_id: "db.stats".into(),
                params: serde_json::json!({}),
                knob_overrides: BTreeMap::default(),
            }),
        ];
        let ids: Vec<_> = requests
            .iter()
            .map(|request| client.submit(request).unwrap())
            .collect();
        client.begin_view(lease(key()));
        let query = client.submit(&properties(key())).unwrap();
        client.begin_view(lease(ViewKey {
            epoch: key().epoch + 1,
            ..key()
        }));
        assert!(client.pending[&query].cancelled.load(Ordering::Acquire));
        for id in &ids {
            assert!(!client.pending[id].cancelled.load(Ordering::Acquire));
        }
        for (index, id) in ids.into_iter().enumerate() {
            let status = crate::response::SessionStatus::query_only(key().session, Some(key()));
            let stamp = Stamp {
                connection: client.connection,
                generation: 0,
                request: id.0,
            };
            let credit = client.budget.reserve(4096).unwrap();
            let reply = if index == 4 {
                let bytes = serde_json::to_vec(&serde_json::json!({"key":key(),"outcome":"accepted","recovery":"not_needed","readiness":"ready","publication":"queued","report":{"availability":"available","data":{"output":{"modules":1},"diagnostics":[]}}})).unwrap();
                let len = bytes.len();
                ViewReply::Command(ReplyHandle::new(
                    crate::response::RawCommandResponse::from_frame(
                        bytes,
                        0..len,
                        Some(key().session),
                    )
                    .unwrap(),
                    credit,
                    stamp,
                ))
            } else {
                ViewReply::Status(ReplyHandle::new(status, credit, stamp))
            };
            tx.send(ClientEvent::Response {
                request: id,
                reply: Ok(reply),
            })
            .unwrap();
            let events = client.poll();
            assert!(
                matches!(events.as_slice(), [ClientEvent::Response { request, .. }] if *request == id)
            );
        }
    }
    fn reply(client: &Client, id: RequestId) -> ViewReply {
        ViewReply::Properties(ReplyHandle::new(
            QueryResult {
                key: key(),
                data: PropertyPage {
                    object: ObjectId {
                        kind: ObjectKind::Instance,
                        raw: 11,
                    },
                    properties: vec![Property::Name("source".into())],
                },
                truncated: false,
                next: None,
            },
            client.budget.reserve(4096).unwrap(),
            Stamp {
                connection: client.connection,
                generation: client.generation,
                request: id.0,
            },
        ))
    }
    #[test]
    fn delayed_a_b_a_never_revalidates_first_a() {
        let (mut client, _) = fixture(Limits::default());
        let a = client.begin_view(lease(key()));
        let id = client.submit(&properties(key())).unwrap();
        let old = reply(&client, id);
        assert!(client.accept(&a, id, &old));
        let mut b = key();
        b.epoch += 1;
        client.begin_view(lease(b));
        let final_a = client.begin_view(lease(key()));
        assert_eq!(final_a.key, a.key);
        assert_ne!(final_a.generation, a.generation);
        assert!(!client.accept(&final_a, id, &old));
        assert!(!client.accept(&a, id, &old));
        assert!(client.cached(id).is_none());
    }
    #[test]
    fn cancelled_queued_completion_is_suppressed_before_poll() {
        let (mut client, tx) = fixture(Limits::default());
        let display = client.begin_view(lease(key()));
        let id = client.submit(&properties(key())).unwrap();
        let value = reply(&client, id);
        client.cancel(id);
        assert!(!client.accept(&display, id, &value));
        tx.try_send(ClientEvent::Response {
            request: id,
            reply: Ok(value),
        })
        .unwrap();
        assert!(client.poll().is_empty());
    }
    #[test]
    fn reconnect_numeric_id_reuse_does_not_validate_old_connection() {
        let (mut first, _) = fixture(Limits::default());
        let _ = first.begin_view(lease(key()));
        let id = first.submit(&properties(key())).unwrap();
        let value = reply(&first, id);
        let (mut second, _) = fixture(Limits::default());
        second.connection += 1;
        let display = second.begin_view(lease(key()));
        let reused = second.submit(&properties(key())).unwrap();
        assert_eq!(id, reused);
        assert!(!second.accept(&display, reused, &value));
    }
    #[test]
    fn expired_display_is_unavailable_and_never_rebound() {
        let (mut client, _) = fixture(Limits::default());
        let display = client.begin_view(lease(key()));
        let id = client.submit(&properties(key())).unwrap();
        let value = reply(&client, id);
        client.display.as_mut().unwrap().1 = Instant::now()
            .checked_sub(Duration::from_millis(1))
            .unwrap();
        assert!(!client.accept(&display, id, &value));
        let error = client.submit(&properties(key())).unwrap_err();
        assert_eq!(error.kind, ErrorKind::LeaseExpired);
        assert_eq!(error.message, "displayed lease expired");
        assert_eq!(error.key, Some(key()));
    }
    #[test]
    fn credit_follows_external_reply_after_cache_clear() {
        let (mut client, tx) = fixture(Limits::default());
        let baseline = client.retained_bytes();
        client.begin_view(lease(key()));
        let id = client.submit(&properties(key())).unwrap();
        client.shared.queue.lock().unwrap().commands.clear();
        let value = reply(&client, id);
        tx.try_send(ClientEvent::Response {
            request: id,
            reply: Ok(value),
        })
        .unwrap();
        let events = client.poll();
        let used = client.retained_bytes();
        assert_eq!(used, baseline + 4096);
        let cached = client.cached(id).unwrap();
        client.cache.clear();
        assert_eq!(client.retained_bytes(), used);
        drop(events);
        assert_eq!(client.retained_bytes(), used);
        drop(cached);
        assert_eq!(client.retained_bytes(), baseline);
    }
    #[test]
    fn completed_release_preserves_other_same_key_replies_external_credit_and_pending_guards() {
        let (mut client, tx) = fixture(Limits::default());
        let display = client.begin_view(lease(key()));
        let baseline = client.retained_bytes();
        let first = client.submit(&properties(key())).unwrap();
        let second = client.submit(&properties(key())).unwrap();
        client.shared.queue.lock().unwrap().commands.clear();
        for id in [first, second] {
            tx.try_send(ClientEvent::Response {
                request: id,
                reply: Ok(reply(&client, id)),
            })
            .unwrap();
        }
        drop(client.poll());
        assert_eq!(client.retained_bytes(), baseline + 8192);
        let held = client.cached(first).unwrap();
        client.release_completed(first);
        assert!(
            client.cached(first).is_none(),
            "released completed reply remains cached"
        );
        assert!(
            client.cached(second).is_some(),
            "same-key reply with another request was removed"
        );
        assert!(
            client.accept(&display, first, &held),
            "external handle invalidated by cache release"
        );
        assert_eq!(
            client.retained_bytes(),
            baseline + 8192,
            "external handle lost its byte credit"
        );
        client.release_completed(first);
        drop(held);
        assert_eq!(client.retained_bytes(), baseline + 4096);
        client.release_completed(second);
        assert_eq!(client.retained_bytes(), baseline);
        let pending = client.submit(&properties(key())).unwrap();
        client.release_completed(pending);
        assert!(client.pending.contains_key(&pending));
        assert!(!client.pending[&pending].cancelled.load(Ordering::Acquire));
        client.cancel(pending);
        client.release_completed(pending);
        assert!(client.pending[&pending].cancelled.load(Ordering::Acquire));
    }
    #[test]
    fn admission_and_cancel_are_nonblocking_with_full_and_locked_queue() {
        let limits = Limits {
            requests_per_client: 1,
            ..Limits::default()
        };
        let (mut client, _) = fixture(limits);
        let id = client
            .submit(&Request::AcquireLatest(AcquireLatest {}))
            .unwrap();
        let error = client
            .submit(&Request::AcquireLatest(AcquireLatest {}))
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::ResourceExhausted);
        let shared = client.shared.clone();
        let guard = shared.queue.lock().unwrap();
        let start = Instant::now();
        client.cancel(id);
        assert!(client.poll().is_empty());
        assert!(start.elapsed() < Duration::from_millis(50));
        assert!(client.pending[&id].cancelled.load(Ordering::Acquire));
        drop(guard);
    }
    #[test]
    fn exhausted_display_generation_fails_closed() {
        let (mut client, _) = fixture(Limits::default());
        client.generation = u64::MAX;
        let display = client.begin_view(lease(key()));
        let value = reply(&client, RequestId(2));
        assert!(!client.accept(&display, RequestId(2), &value));
        assert!(client.closed);
        assert_eq!(
            client.submit(&properties(key())).unwrap_err().kind,
            ErrorKind::Unavailable
        );
    }
    #[test]
    fn connection_identity_counter_never_wraps_or_reuses() {
        let counter = AtomicU64::new(u64::MAX - 1);
        assert_eq!(next_connection(&counter).unwrap(), u64::MAX - 1);
        let error = next_connection(&counter).unwrap_err();
        assert_eq!(error.kind, ErrorKind::ResourceExhausted);
        assert_eq!(error.message, "connection identities exhausted");
        assert_eq!(counter.load(Ordering::Acquire), u64::MAX);
        assert!(next_connection(&counter).is_err());
    }
    #[test]
    fn explicit_tile_and_prefetch_caps_refuse_before_queue_growth() {
        use crate::request::{LayerKind, TileQuery};
        use sc_core::geom::{Point, Rect};
        let limits = Limits {
            requests_per_client: 3,
            tile_requests: 2,
            prefetch_requests: 1,
            ..Limits::default()
        };
        let (mut client, _) = fixture(limits);
        client.begin_view(lease(key()));
        let request = Request::TileQuery(TileQuery {
            lease: LeaseId(7),
            key: key(),
            rect: Rect::new(Point { x: -1, y: -1 }, Point { x: 1, y: 1 }),
            lod: 2,
            layers: vec![LayerKind::Instances],
            max_records: 1,
        });
        client.prefetch(&request).unwrap();
        let error = client.prefetch(&request).unwrap_err();
        assert_eq!(error.kind, ErrorKind::ResourceExhausted);
        assert_eq!(error.message, "client in-flight request limit reached");
        client.submit(&request).unwrap();
        assert_eq!(
            client.submit(&request).unwrap_err().kind,
            ErrorKind::ResourceExhausted
        );
        assert_eq!(client.pending.len(), 2);
        assert_eq!(client.shared.queue.lock().unwrap().commands.len(), 2);
    }
    #[test]
    fn large_caller_string_capacity_cannot_enter_a_small_queue_credit() {
        let (mut client, _) = fixture(Limits {
            cache_bytes: 64_000,
            ..Limits::default()
        });
        client.begin_view(lease(key()));
        let baseline = client.retained_bytes();
        let mut text =
            String::with_capacity(usize::try_from(client.limits.cache_bytes).unwrap() + 1);
        text.push('x');
        let capacity = text.capacity();
        let request = Request::SearchQuery(crate::request::SearchQuery {
            lease: LeaseId(7),
            key: key(),
            limit: 8,
            cursor: None,
            text,
        });
        client.submit(&request).unwrap();
        assert!(
            client.retained_bytes() < capacity as u64,
            "caller capacity entered client ownership"
        );
        let queue = client.shared.queue.lock().unwrap();
        let command = queue.commands.front().unwrap();
        assert!(client.retained_bytes() - baseline >= command.wire.capacity() as u64);
        let json: serde_json::Value = serde_json::from_slice(&command.wire[24..]).unwrap();
        assert_eq!(json["params"]["text"], "x");
        let Request::SearchQuery(query) = &request else {
            panic!("wrong source family")
        };
        assert_eq!(query.text.capacity(), capacity);
    }
    #[test]
    fn opaque_caller_map_and_vector_backing_never_enters_the_client() {
        let (mut client, _) = fixture(Limits {
            cache_bytes: 64_000,
            ..Limits::default()
        });
        client.begin_view(lease(key()));
        let mut map = serde_json::Map::with_capacity(100_000);
        let mut items = Vec::with_capacity(100_000);
        items.push(serde_json::Value::Bool(true));
        map.insert("items".into(), serde_json::Value::Array(items));
        let request = Request::CommandRequest(crate::request::CommandRequest {
            expected: key(),
            registry_id: "db.stats".into(),
            params: serde_json::Value::Object(map),
            knob_overrides: BTreeMap::new(),
        });
        client.submit(&request).unwrap();
        assert!(client.retained_bytes() <= 64_000);
        drop(request);
        let queue = client.shared.queue.lock().unwrap();
        let command = queue.commands.front().unwrap();
        let json: serde_json::Value = serde_json::from_slice(&command.wire[24..]).unwrap();
        assert_eq!(json["params"]["params"]["items"], serde_json::json!([true]));
        assert!(command.wire.capacity() < 4096);
    }
    #[test]
    fn returned_failures_keep_credit_until_the_caller_drops_them() {
        let error =
            ViewError::new(ErrorKind::Unavailable, "held unavailable error").with_key(key());
        let payload=serde_json::to_vec(&serde_json::json!({"jsonrpc":"2.0","id":"2","error":{"code":error.kind.code(),"message":error.message,"data":error}})).unwrap();
        let frame = crate::frame::encode_frame(
            &crate::frame::Frame {
                kind: crate::frame::FrameKind::Json,
                request_id: 2,
                payload,
            },
            &Limits::default(),
        )
        .unwrap();
        let (mut client, tx) = fixture(Limits::default());
        let baseline = client.retained_bytes();
        let id = client
            .submit(&Request::AcquireLatest(AcquireLatest {}))
            .unwrap();
        client.shared.queue.lock().unwrap().commands.clear();
        let mut decoder =
            ResponseDecoder::with_budget(client.limits.clone(), client.budget.clone());
        decoder
            .expect(id, &Request::AcquireLatest(AcquireLatest {}))
            .unwrap();
        let (_, reply) = decoder.feed(&frame).unwrap().pop().unwrap();
        tx.try_send(ClientEvent::Response { request: id, reply })
            .unwrap();
        let held = client.poll();
        assert!(
            client.retained_bytes() > baseline,
            "returned failure lost its response credit"
        );
        drop(held);
        assert_eq!(client.retained_bytes(), baseline);
    }
    #[test]
    fn caller_held_errors_eventually_refuse_admission_and_refund_on_last_drop() {
        let error =
            ViewError::new(ErrorKind::Unavailable, "retained unavailable error").with_key(key());
        let payload = |id: u64| {
            serde_json::to_vec(&serde_json::json!({"jsonrpc":"2.0","id":id.to_string(),"error":{"code":error.kind.code(),"message":error.message,"data":error}})).unwrap()
        };
        let allowance = payload(2).len() as u64 * 16 + 4096;
        let terminal_bytes = Limits::default().string_bytes * 4 + 8192;
        let (mut client, tx) = fixture(Limits {
            cache_bytes: terminal_bytes + 3 * allowance + 1024,
            ..Limits::default()
        });
        let baseline = client.retained_bytes();
        let mut held = Vec::new();
        let mut decoder =
            ResponseDecoder::with_budget(client.limits.clone(), client.budget.clone());
        for _ in 0..3 {
            let id = client
                .submit(&Request::AcquireLatest(AcquireLatest {}))
                .unwrap();
            client.shared.queue.lock().unwrap().commands.clear();
            decoder
                .expect(id, &Request::AcquireLatest(AcquireLatest {}))
                .unwrap();
            let frame = crate::frame::encode_frame(
                &crate::frame::Frame {
                    kind: crate::frame::FrameKind::Json,
                    request_id: id.0,
                    payload: payload(id.0),
                },
                &client.limits,
            )
            .unwrap();
            let (_, reply) = decoder.feed(&frame).unwrap().pop().unwrap();
            tx.try_send(ClientEvent::Response { request: id, reply })
                .unwrap();
            held.extend(client.poll());
            assert!(client.retained_bytes() <= client.limits.cache_bytes);
        }
        let failure = client
            .submit(&Request::AcquireLatest(AcquireLatest {}))
            .unwrap_err();
        assert_eq!(failure.kind, ErrorKind::ResourceExhausted);
        assert_eq!(failure.message, "client cache_bytes exhausted");
        let ClientEvent::Response {
            reply: Err(first), ..
        } = &held[0]
        else {
            panic!("missing failure")
        };
        let cloned = first.clone();
        assert_eq!(cloned.key, Some(key()));
        assert_eq!(cloned.session, Some(key().session));
        assert_eq!(cloned.message, "retained unavailable error");
        drop(held);
        assert_eq!(client.retained_bytes(), baseline + allowance);
        drop(cloned);
        assert_eq!(client.retained_bytes(), baseline);
    }
    #[test]
    fn disconnected_error_keeps_credit_after_client_drop() {
        let (client, _) = fixture(Limits::default());
        let budget = client.budget.clone();
        let failure = terminal_error(
            ViewError::new(ErrorKind::Unavailable, "closed transport").with_key(key()),
            &client.shared,
            client.connection,
        );
        drop(client);
        assert!(budget.used() > 0);
        assert_eq!(failure.kind, ErrorKind::Unavailable);
        assert_eq!(failure.key, Some(key()));
        drop(failure);
        assert_eq!(budget.used(), 0);
    }
    #[test]
    fn beginning_an_old_lease_does_not_restart_its_observed_expiry() {
        let (mut client, _) = fixture(Limits::default());
        Arc::get_mut(&mut client.shared).unwrap().started = Instant::now()
            .checked_sub(Duration::from_millis(100))
            .unwrap();
        client.shared.renewed_lease.store(7, Ordering::Release);
        client.shared.renewed_until.store(10, Ordering::Release);
        let display = client.begin_view(lease(key()));
        let value = reply(&client, RequestId(2));
        assert!(!client.accept(&display, RequestId(2), &value));
        let error = client.submit(&properties(key())).unwrap_err();
        assert_eq!(error.kind, ErrorKind::LeaseExpired);
        assert_eq!(error.key, Some(key()));
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "test fixtures")]
mod worker_tests {
    use super::*;
    use crate::{
        LeaseId, ObjectId, ObjectKind, SessionId,
        frame::{Frame, FrameKind, encode_frame},
        request::{AcquireLatest, PropertiesQuery},
    };
    use std::{
        io::{Read, Write},
        os::unix::net::UnixStream,
    };
    fn key() -> ViewKey {
        ViewKey {
            session: SessionId([2; 16]),
            design: 1,
            generation: 0,
            epoch: 3,
            revision: 0,
        }
    }
    fn receive(peer: &mut UnixStream) -> (u64, serde_json::Value) {
        let mut header = [0; 24];
        peer.read_exact(&mut header).unwrap();
        let h = crate::frame::FrameHeader::decode(&header, &Limits::default()).unwrap();
        let mut payload = vec![0; h.payload_bytes];
        peer.read_exact(&mut payload).unwrap();
        (h.request_id, serde_json::from_slice(&payload).unwrap())
    }
    fn respond(peer: &mut UnixStream, id: u64, value: &impl serde::Serialize) {
        let payload = serde_json::to_vec(
            &serde_json::json!({"jsonrpc":"2.0","id":id.to_string(),"result":value}),
        )
        .unwrap();
        let frame = encode_frame(
            &Frame {
                kind: FrameKind::Json,
                request_id: id,
                payload,
            },
            &Limits::default(),
        )
        .unwrap();
        for chunk in frame.chunks(3) {
            peer.write_all(chunk).unwrap();
        }
    }
    fn start(
        limits: Limits,
    ) -> (
        Client,
        UnixStream,
        std::sync::mpsc::Receiver<Result<(), ViewError>>,
    ) {
        let budget = Budget::new(limits.cache_bytes);
        let terminal = Arc::new(
            budget
                .reserve(limits.string_bytes.saturating_mul(4).saturating_add(8192))
                .unwrap(),
        );
        let (io, peer) = UnixStream::pair().unwrap();
        io.set_nonblocking(true).unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        peer.set_write_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let input = io.try_clone().unwrap();
        let (events_tx, events) =
            std::sync::mpsc::sync_channel(usize::try_from(limits.requests_per_client + 1).unwrap());
        let (done_tx, done) = std::sync::mpsc::channel();
        let shared = Arc::new(Shared {
            stop: AtomicBool::new(false),
            queue: Mutex::new(Queue {
                next: 2,
                commands: VecDeque::new(),
            }),
            started: Instant::now(),
            renewed_lease: AtomicU64::new(0),
            renewed_until: AtomicU64::new(0),
            expired_lease: AtomicU64::new(0),
            _bookkeeping: None,
            renewal_active: AtomicBool::new(false),
            terminal,
        });
        let ws = shared.clone();
        let wb = budget.clone();
        let wl = limits.clone();
        std::thread::spawn(move || {
            let result = worker::service(input, io, wl, &wb, 99, &ws, &events_tx);
            done_tx.send(result).unwrap();
        });
        (
            Client {
                worker: None,
                events,
                shared,
                budget,
                limits,
                pending: BTreeMap::new(),
                cache: ReplyCache::new(),
                connection: 99,
                generation: 0,
                display: None,
                ready: false,
                closed: false,
            },
            peer,
            done,
        )
    }
    fn handshake(client: &mut Client, peer: &mut UnixStream) {
        let (id, request) = receive(peer);
        assert_eq!(id, 1);
        assert_eq!(request["method"], "hello");
        assert_eq!(request["params"]["version"]["major"], 1);
        respond(
            peer,
            id,
            &HelloResponse {
                version: crate::request::Version::CURRENT,
                status: crate::response::SessionStatus::query_only(key().session, Some(key())),
                limits: client.limits.clone(),
                timing: crate::timing::TimingCapability {
                    configuration: None,
                    positive_analysis: false,
                },
            },
        );
        let deadline = Instant::now() + Duration::from_secs(2);
        while !client.ready {
            let events = client.poll();
            assert!(events.iter().all(|e| matches!(
                e,
                ClientEvent::Response {
                    reply: Ok(ViewReply::Hello(_)),
                    ..
                }
            )));
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
    }
    fn completed(client: &mut Client, id: RequestId) -> ViewReply {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let mut events = client.poll();
            if let Some(event) = events.pop() {
                assert_eq!(events.len(), 0);
                match event {
                    ClientEvent::Response { request, reply } if request == id => {
                        return reply.unwrap();
                    }
                    other => panic!("unexpected event while awaiting {id:?}: {other:?}"),
                }
            }
            assert!(Instant::now() < deadline, "missing response {id:?}");
            std::thread::yield_now();
        }
    }
    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "one real worker sequence checks net page ownership and retained endpoint data"
    )]
    fn real_worker_net_pages_release_cache_credit_on_continuation_and_endpoint_selection() {
        use crate::{
            request::{Cursor, NetQuery},
            response::{EndpointGeometry, JoinedNet, NetEndpoint},
        };
        let (mut client, mut peer, done) = start(Limits {
            refresh_ms: 1,
            ..Limits::default()
        });
        handshake(&mut client, &mut peer);
        let display = client.begin_view(Lease {
            lease: LeaseId(1),
            key: key(),
            idle_ms: 60000,
        });
        let baseline = client.retained_bytes();
        let net = ObjectId {
            kind: ObjectKind::Net,
            raw: 0,
        };
        let mut query = NetQuery {
            lease: LeaseId(1),
            key: key(),
            net,
            limit: 1,
            cursor: None,
        };
        let mut endpoint_selection = None;
        for page_number in 0..2 {
            let id = client.submit(&Request::NetQuery(query.clone())).unwrap();
            let (wire_id, wire) = receive(&mut peer);
            assert_eq!(wire_id, id.0);
            assert_eq!(wire["method"], "net_query");
            assert_eq!(
                wire["params"]["cursor"],
                serde_json::to_value(&query.cursor).unwrap()
            );
            let pin = ObjectId {
                kind: ObjectKind::Pin,
                raw: page_number,
            };
            let bounds = [10, 20, 30, 40];
            let continuation = (page_number == 0).then(|| Cursor("continuation".into()));
            respond(
                &mut peer,
                id.0,
                &QueryResult {
                    key: key(),
                    data: NetPage {
                        net,
                        joined: JoinedNet::Available { net },
                        total_endpoints: 2,
                        omitted_endpoints: 1,
                        unavailable_geometry: 0,
                        omitted_connections: 0,
                        endpoints: vec![NetEndpoint {
                            object: pin,
                            owner: ObjectId {
                                kind: ObjectKind::Instance,
                                raw: 0,
                            },
                            name: format!("P{page_number}"),
                            bit: None,
                            net,
                            geometry: EndpointGeometry::Available {
                                source: pin,
                                bounds,
                                anchor: [10, 20],
                            },
                        }],
                        connections: vec![],
                    },
                    truncated: continuation.is_some(),
                    next: continuation,
                },
            );
            let reply = completed(&mut client, id);
            assert!(client.accept(&display, id, &reply));
            assert!(
                client.cached(id).is_some(),
                "regression must exercise Client::poll cache insertion"
            );
            let charged = client.retained_bytes();
            assert!(charged > baseline);
            client.release_completed(id); // Same ownership transfer used by Session before Inspection owns the page.
            assert!(
                client.accept(&display, id, &reply),
                "ownership transfer changed reply acceptance"
            );
            assert_eq!(
                client.retained_bytes(),
                charged,
                "caller-held page was refunded early"
            );
            let ViewReply::Net(page) = reply else {
                panic!("expected real decoded net page");
            };
            if page_number == 0 {
                query.cursor = page.next.clone(); // UI continuation retains only the cursor.
            } else {
                endpoint_selection = Some((
                    page.data.endpoints[0].object,
                    page.data.endpoints[0].geometry,
                ));
            }
            drop(page); // UI continuation or endpoint selection drops the previous page.
            assert_eq!(
                client.retained_bytes(),
                baseline,
                "page {page_number} remains charged after consumer release"
            );
            assert!(client.cached(id).is_none());
        }
        assert_eq!(
            endpoint_selection,
            Some((
                ObjectId {
                    kind: ObjectKind::Pin,
                    raw: 1
                },
                EndpointGeometry::Available {
                    source: ObjectId {
                        kind: ObjectKind::Pin,
                        raw: 1
                    },
                    bounds: [10, 20, 30, 40],
                    anchor: [10, 20]
                }
            ))
        );
        drop(client);
        assert!(done.recv_timeout(Duration::from_secs(2)).unwrap().is_ok());
    }
    #[test]
    fn peer_eof_is_seen_while_no_request_is_sent() {
        let (mut client, mut peer, done) = start(Limits {
            refresh_ms: 1,
            ..Limits::default()
        });
        handshake(&mut client, &mut peer);
        drop(peer);
        let error = done
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::Unavailable);
        assert_eq!(error.message, "local rpc-proxy closed stdout");
    }
    #[test]
    fn held_engine_command_survives_one_slot_expiry() {
        held_engine_command_survives(false);
    }
    #[test]
    fn held_engine_command_survives_renewal_timeout() {
        held_engine_command_survives(true);
    }
    #[allow(
        clippy::too_many_lines,
        reason = "real worker/socket witness covers expiry and late renewal independently of engine delivery"
    )]
    fn held_engine_command_survives(renewal_timeout: bool) {
        let limits = Limits {
            requests_per_client: if renewal_timeout { 2 } else { 1 },
            refresh_ms: 1,
            query_soft_deadline_ms: 50,
            lease_renew_ms: 10,
            lease_idle_ms: if renewal_timeout { 1500 } else { 80 },
            ..Limits::default()
        };
        let (mut client, mut peer, done) = start(limits.clone());
        handshake(&mut client, &mut peer);
        let acquire = client
            .submit(&Request::AcquireLatest(AcquireLatest {}))
            .unwrap();
        assert_eq!(receive(&mut peer).0, acquire.0);
        let lease = Lease {
            lease: LeaseId(7),
            key: key(),
            idle_ms: limits.lease_idle_ms,
        };
        respond(&mut peer, acquire.0, &lease);
        let deadline = Instant::now() + Duration::from_secs(2);
        while client.pending.contains_key(&acquire) {
            client.poll();
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        client.begin_view(lease);
        let command = client
            .submit(&Request::CommandRequest(crate::request::CommandRequest {
                expected: key(),
                registry_id: "db.stats".into(),
                params: serde_json::json!({}),
                knob_overrides: BTreeMap::new(),
            }))
            .unwrap();
        let (id, request) = receive(&mut peer);
        assert_eq!(id, command.0);
        assert_eq!(request["method"], "command_request");
        let renewal = if renewal_timeout {
            let (id, request) = receive(&mut peer);
            assert_eq!(request["method"], "renew_lease");
            Some(id)
        } else {
            None
        };
        std::thread::sleep(Duration::from_millis(if renewal_timeout {
            90
        } else {
            120
        }));
        assert!(
            matches!(done.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty)),
            "display lifetime ended the healthy transport"
        );
        assert!(!client.lease_valid(), "display expiry must remain explicit");
        peer.set_nonblocking(true).unwrap();
        let mut byte = [0];
        assert_eq!(
            peer.read(&mut byte).unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock,
            "display expiry sent engine cancellation"
        );
        peer.set_nonblocking(false).unwrap();
        if let Some(renewal) = renewal {
            respond(&mut peer, renewal, &());
        }
        respond(
            &mut peer,
            command.0,
            &serde_json::json!({"key":key(),"outcome":"accepted","recovery":"not_needed","readiness":"ready","publication":"queued","report":{"availability":"available","data":{"output":{"modules":1},"diagnostics":[]}}}),
        );
        let deadline = Instant::now() + Duration::from_secs(2);
        let terminal = loop {
            let mut terminal = None;
            for event in client.poll() {
                match event {
                    ClientEvent::Response { request, reply } if request == command => {
                        terminal = Some(reply.unwrap());
                    }
                    other => panic!("unexpected event: {other:?}"),
                }
            }
            if let Some(terminal) = terminal {
                break terminal;
            }
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        };
        let ViewReply::Command(terminal) = terminal else {
            panic!("missing actual terminal result")
        };
        assert_eq!(terminal.outcome, crate::response::CommandOutcome::Accepted);
        assert_eq!(
            terminal.recovery,
            crate::response::CommandRecovery::NotNeeded
        );
        assert!(
            !client.lease_valid(),
            "late renewal revived the expired display"
        );
        let error = client
            .submit(&Request::PropertiesQuery(PropertiesQuery {
                lease: LeaseId(7),
                key: key(),
                object: ObjectId {
                    kind: ObjectKind::Instance,
                    raw: 0,
                },
                limit: 1,
                cursor: None,
            }))
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::LeaseExpired);
        drop(client);
        assert!(done.recv_timeout(Duration::from_secs(2)).unwrap().is_ok());
    }
    #[test]
    fn saturated_ordinary_admission_still_sends_one_ordered_cancel() {
        let (mut client, mut peer, done) = start(Limits {
            requests_per_client: 2,
            refresh_ms: 1,
            ..Limits::default()
        });
        handshake(&mut client, &mut peer);
        let first = client
            .submit(&Request::AcquireLatest(AcquireLatest {}))
            .unwrap();
        let second = client
            .submit(&Request::AcquireLatest(AcquireLatest {}))
            .unwrap();
        assert_eq!(receive(&mut peer).0, first.0);
        assert_eq!(receive(&mut peer).0, second.0);
        let remaining = client.limits.cache_bytes - client.budget.used();
        let held = client.budget.reserve(remaining).unwrap();
        client.cancel(first);
        let (cancel_id, request) = receive(&mut peer);
        assert!(cancel_id > second.0);
        assert_eq!(request["method"], "cancel_query");
        assert_eq!(request["params"]["request"], first.0);
        respond(&mut peer, cancel_id, &true);
        assert!(client.retained_bytes() <= client.limits.cache_bytes);
        drop(held);
        drop(client);
        assert!(done.recv_timeout(Duration::from_secs(2)).unwrap().is_ok());
    }
    #[test]
    fn partial_write_and_stalled_peer_shutdown_do_not_block_caller() {
        let (mut client, mut peer, done) = start(Limits {
            refresh_ms: 1,
            ..Limits::default()
        });
        handshake(&mut client, &mut peer);
        client.begin_view(Lease {
            lease: LeaseId(1),
            key: key(),
            idle_ms: 60000,
        });
        let mut text = String::new();
        for _ in 0..4000 {
            text.push('x');
        }
        let query = Request::SearchQuery(crate::request::SearchQuery {
            lease: LeaseId(1),
            key: key(),
            limit: 8,
            cursor: None,
            text,
        });
        let start = Instant::now();
        for _ in 0..8 {
            client.submit(&query).unwrap();
        }
        client.cancel(RequestId(2));
        assert!(start.elapsed() < Duration::from_millis(50));
        let start = Instant::now();
        drop(client);
        assert!(start.elapsed() < Duration::from_millis(50));
        assert!(done.recv_timeout(Duration::from_secs(2)).unwrap().is_ok());
        drop(peer);
    }
    #[test]
    fn one_frozen_lease_is_renewed_and_its_expiry_is_extended() {
        let limits = Limits {
            refresh_ms: 1,
            lease_renew_ms: 10,
            lease_idle_ms: 100,
            ..Limits::default()
        };
        let (mut client, mut peer, done) = start(limits);
        handshake(&mut client, &mut peer);
        let id = client
            .submit(&Request::AcquireLatest(AcquireLatest {}))
            .unwrap();
        assert_eq!(receive(&mut peer).0, id.0);
        respond(
            &mut peer,
            id.0,
            &Lease {
                lease: LeaseId(7),
                key: key(),
                idle_ms: 100,
            },
        );
        let deadline = Instant::now() + Duration::from_secs(2);
        while client.pending.contains_key(&id) {
            client.poll();
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        client.begin_view(Lease {
            lease: LeaseId(7),
            key: key(),
            idle_ms: 100,
        });
        let (renew_id, request) = receive(&mut peer);
        assert!(renew_id > id.0);
        assert_eq!(request["method"], "renew_lease");
        assert_eq!(request["params"]["lease"], 7);
        respond(&mut peer, renew_id, &());
        let old = client.shared.renewed_until.load(Ordering::Acquire);
        let deadline = Instant::now() + Duration::from_secs(2);
        while client.shared.renewed_until.load(Ordering::Acquire) <= old {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        client.display.as_mut().unwrap().1 = Instant::now()
            .checked_sub(Duration::from_millis(1))
            .unwrap();
        assert!(client.lease_valid());
        let request = Request::PropertiesQuery(PropertiesQuery {
            lease: LeaseId(7),
            key: key(),
            object: ObjectId {
                kind: ObjectKind::Instance,
                raw: 0,
            },
            limit: 8,
            cursor: None,
        });
        assert!(client.submit(&request).is_ok());
        drop(client);
        assert!(done.recv_timeout(Duration::from_secs(2)).unwrap().is_ok());
    }
    #[test]
    fn delayed_lease_reply_does_not_add_roundtrip_time_to_idle_duration() {
        let limits = Limits {
            refresh_ms: 1,
            lease_renew_ms: 10,
            lease_idle_ms: 100,
            ..Limits::default()
        };
        let (mut client, mut peer, done) = start(limits);
        handshake(&mut client, &mut peer);
        let id = client
            .submit(&Request::AcquireLatest(AcquireLatest {}))
            .unwrap();
        assert_eq!(receive(&mut peer).0, id.0);
        let request_observed_ms =
            u64::try_from(client.shared.started.elapsed().as_millis()).unwrap();
        std::thread::sleep(Duration::from_millis(60));
        respond(
            &mut peer,
            id.0,
            &Lease {
                lease: LeaseId(7),
                key: key(),
                idle_ms: 100,
            },
        );
        let deadline = Instant::now() + Duration::from_secs(2);
        while client.pending.contains_key(&id) {
            client.poll();
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        assert!(
            client.shared.renewed_until.load(Ordering::Acquire) <= request_observed_ms + 100,
            "reply latency extended the server idle duration"
        );
        drop(client);
        assert!(done.recv_timeout(Duration::from_secs(2)).unwrap().is_ok());
    }
    #[test]
    fn renewal_waits_for_the_single_ordinary_wire_slot() {
        let limits = Limits {
            requests_per_client: 1,
            refresh_ms: 1,
            lease_renew_ms: 20,
            lease_idle_ms: 500,
            ..Limits::default()
        };
        let (mut client, mut peer, done) = start(limits);
        handshake(&mut client, &mut peer);
        let acquire = client
            .submit(&Request::AcquireLatest(AcquireLatest {}))
            .unwrap();
        assert_eq!(receive(&mut peer).0, acquire.0);
        respond(
            &mut peer,
            acquire.0,
            &Lease {
                lease: LeaseId(7),
                key: key(),
                idle_ms: 500,
            },
        );
        let deadline = Instant::now() + Duration::from_secs(2);
        while client.pending.contains_key(&acquire) {
            client.poll();
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        client.begin_view(Lease {
            lease: LeaseId(7),
            key: key(),
            idle_ms: 500,
        });
        let query = client
            .submit(&Request::PropertiesQuery(PropertiesQuery {
                lease: LeaseId(7),
                key: key(),
                object: ObjectId {
                    kind: ObjectKind::Instance,
                    raw: 0,
                },
                limit: 8,
                cursor: None,
            }))
            .unwrap();
        assert_eq!(receive(&mut peer).0, query.0);
        std::thread::sleep(Duration::from_millis(30));
        peer.set_read_timeout(Some(Duration::from_millis(10)))
            .unwrap();
        let mut byte = [0];
        let read = peer.read(&mut byte);
        assert!(
            read.as_ref().is_err_and(|e| matches!(
                e.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
            )),
            "renewal exceeded ordinary capacity: {read:?}"
        );
        peer.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        respond(
            &mut peer,
            query.0,
            &QueryResult {
                key: key(),
                data: PropertyPage {
                    object: ObjectId {
                        kind: ObjectKind::Instance,
                        raw: 0,
                    },
                    properties: vec![],
                },
                truncated: false,
                next: None,
            },
        );
        let (_, request) = receive(&mut peer);
        assert_eq!(request["method"], "renew_lease");
        drop(client);
        assert!(done.recv_timeout(Duration::from_secs(2)).unwrap().is_ok());
    }
    #[test]
    fn transient_renewal_refusal_keeps_the_lease_and_retries_in_an_ordinary_slot() {
        let limits = Limits {
            requests_per_client: 1,
            refresh_ms: 1,
            lease_renew_ms: 20,
            lease_idle_ms: 500,
            ..Limits::default()
        };
        let (mut client, mut peer, done) = start(limits);
        handshake(&mut client, &mut peer);
        let id = client
            .submit(&Request::AcquireLatest(AcquireLatest {}))
            .unwrap();
        assert_eq!(receive(&mut peer).0, id.0);
        respond(
            &mut peer,
            id.0,
            &Lease {
                lease: LeaseId(7),
                key: key(),
                idle_ms: 500,
            },
        );
        let deadline = Instant::now() + Duration::from_secs(2);
        while client.pending.contains_key(&id) {
            client.poll();
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        client.begin_view(Lease {
            lease: LeaseId(7),
            key: key(),
            idle_ms: 500,
        });
        let old_until = client.shared.renewed_until.load(Ordering::Acquire);
        for kind in [ErrorKind::Busy, ErrorKind::ResourceExhausted] {
            let (renew, request) = receive(&mut peer);
            assert_eq!(request["method"], "renew_lease");
            assert_eq!(
                client
                    .submit(&Request::AcquireLatest(AcquireLatest {}))
                    .unwrap_err()
                    .kind,
                ErrorKind::ResourceExhausted
            );
            let mut error = ViewError::new(kind, "temporary renewal refusal").with_key(key());
            error.retry = Some(crate::error::Retry {
                retryable: true,
                after_ms: Some(2),
            });
            let payload=serde_json::to_vec(&serde_json::json!({"jsonrpc":"2.0","id":renew.to_string(),"error":{"code":error.kind.code(),"message":error.message,"data":error}})).unwrap();
            peer.write_all(
                &encode_frame(
                    &Frame {
                        kind: FrameKind::Json,
                        request_id: renew,
                        payload,
                    },
                    &client.limits,
                )
                .unwrap(),
            )
            .unwrap();
        }
        let (renew, request) = receive(&mut peer);
        assert_eq!(request["method"], "renew_lease");
        respond(&mut peer, renew, &());
        let deadline = Instant::now() + Duration::from_secs(2);
        while client.shared.renewed_until.load(Ordering::Acquire) <= old_until {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        assert!(client.lease_valid());
        let errors = client.poll();
        let mut kinds = Vec::new();
        for event in errors {
            if let ClientEvent::Response {
                reply: Err(error), ..
            } = event
            {
                kinds.push(error.kind);
                assert_eq!(error.message, "temporary renewal refusal");
                assert_eq!(error.key, Some(key()));
                assert_eq!(error.retry.as_ref().unwrap().after_ms, Some(2));
            }
        }
        assert_eq!(kinds, vec![ErrorKind::Busy, ErrorKind::ResourceExhausted]);
        drop(client);
        assert!(done.recv_timeout(Duration::from_secs(2)).unwrap().is_ok());
    }
}
