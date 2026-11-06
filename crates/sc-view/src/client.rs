//! Bounded asynchronous local checkpoint client.
#![allow(
    clippy::disallowed_methods,
    reason = "transport deadlines and worker lifetime are runtime state, outside design results"
)]
mod decode;
mod prepared;
mod worker;
use crate::{
    RequestId, Validate, ViewKey,
    cache::{Budget, ReplyCache, ReplyHandle, Stamp, TilePool, TileTransaction},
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
pub use prepared::{CallerBuffer, CallerCredit, CommandPreparation, PreparedCommand};
/// An asynchronous failure retains its exact typed fields and byte credit.
pub type ClientError = ReplyHandle<ViewError>;
#[cfg(test)]
use std::time::Duration;
use std::{
    collections::{BTreeMap, VecDeque},
    ops::Deref,
    path::PathBuf,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{Receiver, TryRecvError},
    },
    time::Instant,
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
    History(ReplyHandle<QueryResult<Vec<crate::response::HistoryEntry>>>),
    Unit(ReplyHandle<()>),
    Cancelled(ReplyHandle<bool>),
    Command(ReplyHandle<RawCommandResponse>),
    Status(ReplyHandle<crate::response::SessionStatus>),
    Observations(ReplyHandle<crate::observation::RawObservationPage>),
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
            Self::History(v) => Some(v.key),
            Self::Command(v) => v.key,
            Self::Status(v) => v.key,
            Self::Unit(_)
            | Self::Cancelled(_)
            | Self::RegistryList(_)
            | Self::Observations(_)
            | Self::RegistryDescription(_)
            | Self::CommandCancelled(_) => None,
        }
    }
    pub(crate) fn stamp(&self) -> Stamp {
        match self {
            Self::Hello(v) => v.stamp(),
            Self::Lease(v) => v.stamp(),
            Self::Tile(v) => v.stamp(),
            Self::Properties(v) => v.stamp(),
            Self::Hierarchy(v) | Self::Search(v) => v.stamp(),
            Self::Net(v) => v.stamp(),
            Self::Timing(v) => v.stamp(),
            Self::History(v) => v.stamp(),
            Self::Unit(v) => v.stamp(),
            Self::Cancelled(v) => v.stamp(),
            Self::Command(v) => v.stamp(),
            Self::Status(v) => v.stamp(),
            Self::Observations(v) => v.stamp(),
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
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DisplayRequest {
    pub connection: u64,
    pub lease: crate::LeaseId,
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
    Display(DisplayRequest),
    Lease(LeaseIdentity),
    Acquire(u64),
    Session,
    Engine,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LeaseIdentity {
    acquisition: u64,
    lease: crate::LeaseId,
    key: ViewKey,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum LeaseRole {
    Acquiring,
    Held,
    Displayed,
    Candidate,
    Retiring,
}
struct LeaseRecord {
    acquisition: u64,
    lease: Option<Lease>,
    role: LeaseRole,
    valid: bool,
    deadline: Instant,
    next_renew: Instant,
    next_release: Instant,
    release_pending: bool,
    renewal_pending: bool,
    acquisition_cancelled: Arc<AtomicBool>,
}
struct CallerLease {
    acquisition: u64,
    lease: Option<Lease>,
    view: Option<DisplayRequest>,
    role: LeaseRole,
}
#[derive(Default)]
struct LeaseSignal {
    incarnation: AtomicU64,
    deadline: AtomicU64,
    expired: AtomicU64,
    retire: AtomicU64,
}
impl LeaseSignal {
    fn usable(&self, acquisition: u64, elapsed: u128) -> bool {
        // The worker publishes a fresh incarnation only after its deadline. It
        // clears the incarnation before reuse. IDs never repeat, so checking
        // both sides of the atomic snapshot rejects replacement. A stale renewal
        // deadline is conservative. Expiry is permanent for that incarnation.
        self.incarnation.load(Ordering::Acquire) == acquisition
            && self.expired.load(Ordering::Acquire) != acquisition
            && elapsed < u128::from(self.deadline.load(Ordering::Acquire))
            && self.incarnation.load(Ordering::Acquire) == acquisition
    }
    fn publish(&self, record: &LeaseRecord, origin: Instant) {
        if record.lease.is_none() {
            return;
        }
        self.deadline.store(
            u64::try_from(
                record
                    .deadline
                    .saturating_duration_since(origin)
                    .as_millis(),
            )
            .unwrap_or(u64::MAX),
            Ordering::Release,
        );
        if !record.valid {
            self.expired.store(record.acquisition, Ordering::Release);
        }
        self.incarnation
            .store(record.acquisition, Ordering::Release);
    }
}
impl LeaseRecord {
    fn identity(&self) -> Option<LeaseIdentity> {
        self.lease.as_ref().map(|lease| LeaseIdentity {
            acquisition: self.acquisition,
            lease: lease.lease,
            key: lease.key,
        })
    }
}
#[derive(Default)]
struct LeaseLedger {
    records: [Option<LeaseRecord>; 2],
}
impl LeaseLedger {
    fn target_mut(&mut self, target: LeaseIdentity) -> Option<&mut LeaseRecord> {
        self.records
            .iter_mut()
            .flatten()
            .find(|record| record.identity() == Some(target))
    }
    fn remove(&mut self, target: LeaseIdentity) {
        for slot in &mut self.records {
            if slot
                .as_ref()
                .is_some_and(|record| record.identity() == Some(target))
            {
                *slot = None;
            }
        }
    }
}
struct Pending {
    cancelled: Arc<AtomicBool>,
    tile: bool,
    prefetch: bool,
    release: bool,
    scope: RequestScope,
    tile_transaction: Option<TileTransaction>,
    foreground_scratch: Option<crate::cache::Credit>,
}
struct ForegroundCompleted {
    request: RequestId,
    _transaction: TileTransaction,
    scratch: Option<crate::cache::Credit>,
}
pub(super) struct Command {
    id: RequestId,
    expectation: decode::Expectation,
    wire: Vec<u8>,
    response_budget: Option<Arc<Budget>>,
    stamp: Stamp,
    cancelled: Arc<AtomicBool>,
    credit: crate::cache::Credit,
    scope: RequestScope,
    started: Instant,
}
pub(super) struct Queue {
    next: u64,
    commands: VecDeque<Command>,
}
struct WorkerWake {
    sender: std::os::unix::net::UnixDatagram,
    receiver: std::os::unix::net::UnixDatagram,
}
impl WorkerWake {
    fn new() -> Result<Self, ViewError> {
        let (sender, receiver) = std::os::unix::net::UnixDatagram::pair()
            .map_err(|error| ViewError::new(ErrorKind::Unavailable, error.to_string()))?;
        #[cfg(target_vendor = "apple")]
        rustix::net::sockopt::set_socket_nosigpipe(&sender, true)
            .map_err(|error| ViewError::new(ErrorKind::Unavailable, error.to_string()))?;
        sender
            .set_nonblocking(true)
            .map_err(|error| ViewError::new(ErrorKind::Unavailable, error.to_string()))?;
        receiver
            .set_nonblocking(true)
            .map_err(|error| ViewError::new(ErrorKind::Unavailable, error.to_string()))?;
        Ok(Self { sender, receiver })
    }
    fn notify(&self) {
        for _ in 0..2 {
            #[cfg(target_vendor = "apple")]
            let flags = rustix::net::SendFlags::empty();
            #[cfg(not(target_vendor = "apple"))]
            let flags = rustix::net::SendFlags::NOSIGNAL;
            match rustix::net::send(&self.sender, &[1], flags) {
                Err(rustix::io::Errno::INTR) => {}
                // A full queue is already readable; other errors use the timed fallback.
                Ok(_) | Err(_) => return,
            }
        }
    }
}
struct NotifyOnDrop<'a>(&'a Shared);
impl Drop for NotifyOnDrop<'_> {
    fn drop(&mut self) {
        self.0.notify_worker();
    }
}
struct QueueGuard<'a> {
    // Rust drops fields in declaration order: unlock before publishing the wake.
    guard: MutexGuard<'a, Queue>,
    _notify: NotifyOnDrop<'a>,
}
impl Deref for QueueGuard<'_> {
    type Target = Queue;
    fn deref(&self) -> &Queue {
        &self.guard
    }
}
impl std::ops::DerefMut for QueueGuard<'_> {
    fn deref_mut(&mut self) -> &mut Queue {
        &mut self.guard
    }
}
pub(super) struct Shared {
    stop: AtomicBool,
    queue: Mutex<Queue>,
    started: Instant,
    leases: Mutex<LeaseLedger>,
    signals: [LeaseSignal; 2],
    internal_ordinary: AtomicU64,
    live_renewal: AtomicU64,
    lease_budget: Mutex<Option<Arc<Budget>>>,
    terminal: Arc<crate::cache::Credit>,
    wake: Option<WakeNotifier>,
    worker_wake: Option<WorkerWake>,
    #[cfg(test)]
    polling: AtomicBool,
    /// Idle polls entered by the worker; each one ends a full pass.
    #[cfg(test)]
    polls: AtomicU64,
    #[cfg(feature = "review-metrics")]
    review: ReviewAtomic,
    _bookkeeping: Option<crate::cache::Credit>,
}
impl Shared {
    fn notify_worker(&self) {
        if let Some(wake) = &self.worker_wake {
            wake.notify();
        }
    }
    fn try_queue(&self) -> Result<QueueGuard<'_>, ViewError> {
        let guard = self
            .queue
            .try_lock()
            .map_err(|_| ViewError::new(ErrorKind::Busy, "client command admission is busy"))?;
        Ok(QueueGuard {
            guard,
            _notify: NotifyOnDrop(self),
        })
    }
}
/// A bounded notification hook for queued client events.
pub type WakeNotifier = Arc<dyn Fn() + Send + Sync>;
/// Bounded, connection-wide proxy stream and successful tile decode counters.
#[derive(Clone, Copy, Debug, Default)]
pub struct ReviewClientCounters {
    pub stream_read_bytes: u64,
    pub stream_written_bytes: u64,
    pub decoded_tiles: u64,
    pub tile_decode_ns: u64,
    pub tile_requests: u64,
    pub cover_prepare_ns: u64,
    pub cache_hits: u64,
}
#[cfg(feature = "review-metrics")]
#[derive(Default)]
struct ReviewAtomic {
    stream_read_bytes: AtomicU64,
    stream_written_bytes: AtomicU64,
    decoded_tiles: AtomicU64,
    tile_decode_ns: AtomicU64,
    tile_requests: AtomicU64,
    cover_prepare_ns: AtomicU64,
    cache_hits: AtomicU64,
}
#[cfg(feature = "review-metrics")]
#[derive(Clone)]
pub struct ReviewRecorder(Arc<Shared>);
#[cfg(feature = "review-metrics")]
pub struct ReviewTimer {
    shared: Arc<Shared>,
    started: Instant,
}
#[cfg(feature = "review-metrics")]
impl Drop for ReviewTimer {
    fn drop(&mut self) {
        review_add(
            &self.shared.review.cover_prepare_ns,
            u64::try_from(self.started.elapsed().as_nanos()).unwrap_or(u64::MAX),
        );
    }
}
#[cfg(feature = "review-metrics")]
impl ReviewRecorder {
    #[must_use]
    pub fn cover_timer(&self) -> ReviewTimer {
        ReviewTimer {
            shared: self.0.clone(),
            started: Instant::now(),
        }
    }
    pub fn add_cache_hits(&self, hits: u64) {
        review_add(&self.0.review.cache_hits, hits);
    }
}
#[cfg(feature = "review-metrics")]
#[allow(
    deprecated,
    reason = "fetch_update supports the declared Rust 1.95 MSRV"
)]
fn review_add(counter: &AtomicU64, value: u64) {
    let _ = counter.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |old| {
        Some(old.saturating_add(value))
    });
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
    tile_pool: Option<TilePool>,
    tile_completed: Option<ForegroundCompleted>,
    command_budget: Option<Arc<Budget>>,
    connection: u64,
    generation: u64,
    display: Option<DisplayRequest>,
    lease_records: [Option<CallerLease>; 2],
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
        self.shared.notify_worker();
        self.worker
            .join()
            .map_err(|_| "local client worker panicked".to_string())
    }
}
fn maximum_binary_tile_credit(limits: &Limits, max_records: u32) -> Result<u64, ViewError> {
    let records = if max_records == 0 {
        0
    } else {
        u64::from(max_records)
            .checked_mul(2)
            .ok_or_else(|| crate::invalid("tile retained bound overflow"))?
            .max(4)
    };
    let record_bytes = records
        .checked_mul(std::mem::size_of::<crate::tile::TileRecord>() as u64)
        .ok_or_else(|| crate::invalid("tile retained bound overflow"))?;
    let labels = limits
        .tile_label_bytes
        .min(limits.frame_bytes.saturating_sub(64))
        .checked_mul(2)
        .ok_or_else(|| crate::invalid("tile retained bound overflow"))?;
    (crate::cache::encoded_owner_bytes::<TileReply>() as u64)
        .checked_add(record_bytes)
        .and_then(|n| n.checked_add(labels))
        .ok_or_else(|| crate::invalid("tile retained bound overflow"))
}
impl Client {
    /// Upper bound for one validated tile and its independently retained metadata.
    ///
    /// # Errors
    /// Rejects arithmetic overflow in the negotiated allocation limits.
    pub fn maximum_retained_tile_credit(
        limits: &Limits,
        max_records: u32,
    ) -> Result<u64, ViewError> {
        limits
            .json_bytes
            .checked_mul(16)
            .and_then(|n| n.checked_add(4096))
            .and_then(|n| n.checked_add(maximum_binary_tile_credit(limits, max_records).ok()?))
            .ok_or_else(|| crate::invalid("tile retained bound overflow"))
    }
    /// Minimum credit retained by one independently decoded tile and its metadata.
    #[must_use]
    pub const fn minimum_retained_tile_credit() -> u64 {
        4096 + crate::cache::encoded_owner_bytes::<TileReply>() as u64
    }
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
        Self::connect_local_with_wake(target, limits, None)
    }
    /// Connect with an optional callback invoked after an event is queued.
    ///
    /// # Errors
    /// Rejects invalid limits, target paths, or worker startup failure.
    pub fn connect_local_with_wake(
        target: LocalTarget,
        limits: Limits,
        wake: Option<WakeNotifier>,
    ) -> Result<Self, ViewError> {
        limits.validate_config()?;
        if target.executable.as_os_str().is_empty() || target.run.as_os_str().is_empty() {
            return Err(crate::invalid(
                "local executable and run paths must be nonempty",
            ));
        }
        let capacity = usize::try_from(limits.requests_per_client)
            .map_err(|_| crate::invalid("requests_per_client exceeds platform capacity"))?;
        let budget = Budget::new(limits.cache_bytes);
        let bookkeeping = bookkeeping_bytes(&limits)?;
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
            leases: Mutex::new(LeaseLedger::default()),
            signals: std::array::from_fn(|_| LeaseSignal::default()),
            internal_ordinary: AtomicU64::new(0),
            live_renewal: AtomicU64::new(0),
            lease_budget: Mutex::new(None),
            terminal,
            wake,
            worker_wake: Some(WorkerWake::new()?),
            #[cfg(test)]
            polling: AtomicBool::new(false),
            #[cfg(test)]
            polls: AtomicU64::new(0),
            #[cfg(feature = "review-metrics")]
            review: ReviewAtomic::default(),
            _bookkeeping: Some(bookkeeping),
        });
        let connection = next_connection(&CONNECTIONS)?;
        let worker_shared = shared.clone();
        let worker_limits = limits.clone();
        let worker_budget = budget.clone();
        let worker = std::thread::Builder::new()
            .name("view-local-client".into())
            .spawn(move || {
                worker::run_guarded(&worker_shared, &tx, connection, || {
                    worker::run(
                        &target,
                        worker_limits,
                        &worker_budget,
                        connection,
                        &worker_shared,
                        &tx,
                    );
                });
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
            tile_pool: None,
            tile_completed: None,
            command_budget: None,
            connection,
            generation: 0,
            display: None,
            lease_records: [None, None],
            ready: false,
            closed: false,
        })
    }
    /// Clone the callback used for asynchronous delivery, if configured.
    #[must_use]
    pub fn wake_notifier(&self) -> Option<WakeNotifier> {
        self.shared.wake.clone()
    }
    /// Snapshot review counters when built with `review-metrics`.
    #[must_use]
    pub fn review_counters(&self) -> Option<ReviewClientCounters> {
        #[cfg(feature = "review-metrics")]
        {
            let stats = &self.shared.review;
            Some(ReviewClientCounters {
                stream_read_bytes: stats.stream_read_bytes.load(Ordering::Relaxed),
                stream_written_bytes: stats.stream_written_bytes.load(Ordering::Relaxed),
                decoded_tiles: stats.decoded_tiles.load(Ordering::Relaxed),
                tile_decode_ns: stats.tile_decode_ns.load(Ordering::Relaxed),
                tile_requests: stats.tile_requests.load(Ordering::Relaxed),
                cover_prepare_ns: stats.cover_prepare_ns.load(Ordering::Relaxed),
                cache_hits: stats.cache_hits.load(Ordering::Relaxed),
            })
        }
        #[cfg(not(feature = "review-metrics"))]
        None
    }
    #[cfg(feature = "review-metrics")]
    #[must_use]
    pub fn review_recorder(&self) -> ReviewRecorder {
        ReviewRecorder(self.shared.clone())
    }
    /// # Errors
    /// Refuses pre-handshake, expired, invalid or over-budget requests immediately.
    pub fn submit(&mut self, request: &Request) -> Result<RequestId, ViewError> {
        if self.tile_pool.is_some() && is_foreground(request) {
            if matches!(request, Request::ObservationsQuery(_)) {
                return Err(crate::invalid(
                    "observations require prepaid projection scratch",
                ));
            }
            return self.submit_foreground(None, request, 0);
        }
        self.submit_class(request, false)
    }
    /// Marks tile work as speculative, under the separate prefetch cap.
    /// # Errors
    /// Same admission errors as `submit`; only tile queries may be prefetched.
    pub fn prefetch(&mut self, request: &Request) -> Result<RequestId, ViewError> {
        if !matches!(request, Request::TileQuery(_)) {
            return Err(crate::invalid("prefetch requires tile_query"));
        }
        if self.tile_pool.is_some() {
            return self.submit_foreground(None, request, 0);
        }
        self.submit_class(request, true)
    }
    /// Reserve one connection-wide pool for serialized tile work.
    ///
    /// # Errors
    /// Refuses duplicate pools, overflow, or a backing that cannot be admitted.
    pub fn configure_tile_pool(
        &mut self,
        resident: u64,
        replacement: u64,
    ) -> Result<(), ViewError> {
        if self.tile_pool.is_some() {
            return Err(crate::invalid("tile pool already configured"));
        }
        self.tile_pool = Some(TilePool::new(&self.budget, resident, replacement)?);
        Ok(())
    }
    /// Prepay lease-operation and command-terminal capacity outside foreground work.
    ///
    /// # Errors
    /// Refuses undersized, duplicate, unavailable or unadmittable lanes.
    pub fn configure_protected_lanes(&mut self, lease: u64, command: u64) -> Result<(), ViewError> {
        self.negotiated_limits()?;
        if self.command_budget.is_some() {
            return Err(crate::invalid("protected lanes already configured"));
        }
        let (lease_min, command_min) = self.protected_lane_minima()?;
        if lease < lease_min || command < command_min {
            return Err(ViewError::new(
                ErrorKind::ResourceExhausted,
                "protected lane allowance is insufficient",
            ));
        }
        let lease_budget = self.budget.partition_accounted(lease)?;
        let command_budget = self.budget.partition_accounted(command)?;
        let mut slot = self
            .shared
            .lease_budget
            .try_lock()
            .map_err(|_| ViewError::new(ErrorKind::Busy, "lease lane is busy"))?;
        if slot.is_some() {
            return Err(crate::invalid("protected lanes already configured"));
        }
        *slot = Some(lease_budget);
        self.command_budget = Some(command_budget);
        Ok(())
    }
    /// Minimum usable bytes for the independently prepaid lease and command lanes.
    ///
    /// # Errors
    /// Refuses pre-handshake use or overflowing configured limits.
    pub fn protected_lane_minima(&self) -> Result<(u64, u64), ViewError> {
        self.negotiated_limits()?;
        let layout = u64::try_from(Budget::arc_layout_bytes())
            .map_err(|_| crate::invalid("lane layout overflow"))?;
        let lease_min = worker::lease_response_allowance(&self.limits)?
            .checked_add(layout)
            .ok_or_else(|| crate::invalid("lease lane allowance overflow"))?;
        let command_min = worker::command_response_allowance(&self.limits)?
            .checked_add(layout)
            .and_then(|n| n.checked_mul(2))
            .and_then(|n| n.checked_add(self.limits.json_bytes.checked_mul(3)?))
            .and_then(|n| n.checked_add(2048 + crate::frame::HEADER_BYTES as u64))
            .ok_or_else(|| crate::invalid("command lane allowance overflow"))?;
        Ok((lease_min, command_min))
    }
    /// Submit one profile-bounded tile through the prepaid pool.
    ///
    /// # Errors
    /// Refuses an invalid profile, insufficient replacement allowance, or an occupied gate.
    pub fn submit_tile_pooled(
        &mut self,
        view: &DisplayRequest,
        request: &Request,
    ) -> Result<RequestId, ViewError> {
        let Request::TileQuery(query) = request else {
            return Err(crate::invalid("pooled request must be a tile query"));
        };
        request.validate(&self.limits)?;
        let bytes = request_bytes(request, self.limits.json_bytes.saturating_sub(96))?;
        let frame = u64::from(query.max_records)
            .checked_mul(32)
            .and_then(|n| n.checked_add(64))
            .and_then(|n| n.checked_add(self.limits.tile_label_bytes))
            .ok_or_else(|| crate::invalid("tile profile bound overflow"))?
            .min(self.limits.frame_bytes);
        let allowance = |n: u64| n.checked_mul(16).and_then(|n| n.checked_add(4096));
        let need = bytes
            .checked_mul(8)
            .and_then(|n| n.checked_add(2048))
            .and_then(|n| n.checked_add(allowance(self.limits.json_bytes)?))
            .and_then(|n| n.checked_add(allowance(frame)?))
            .ok_or_else(|| crate::invalid("tile replacement allowance overflow"))?;
        let pool = self
            .tile_pool
            .as_ref()
            .ok_or_else(|| crate::invalid("tile pool is not configured"))?;
        if need > pool.replacement() {
            return Err(ViewError::new(
                ErrorKind::ResourceExhausted,
                "tile replacement allowance is insufficient",
            ));
        }
        let transaction = pool.begin()?;
        self.submit_scoped(Some(*view), request, false, Some(transaction), None)
    }
    /// Submit one short foreground request with optional prepaid caller scratch.
    /// The scratch remains charged through terminal delivery and until settlement.
    ///
    /// # Errors
    /// Rejects engine and lease-control requests, insufficient allowance, or a busy gate.
    pub fn submit_foreground(
        &mut self,
        view: Option<&DisplayRequest>,
        request: &Request,
        scratch: u64,
    ) -> Result<RequestId, ViewError> {
        if matches!(request, Request::TileQuery(_)) {
            if scratch != 0 {
                return Err(crate::invalid("tile requests cannot prepay caller scratch"));
            }
            let view = view
                .copied()
                .or(self.display)
                .ok_or_else(|| crate::invalid("tile request requires a view"))?;
            return self.submit_tile_pooled(&view, request);
        }
        if matches!(
            request,
            Request::Hello(_)
                | Request::RenewLease(_)
                | Request::ReleaseLease(_)
                | Request::CommandRequest(_)
                | Request::Undo(_)
                | Request::Redo(_)
                | Request::CancelCommand(_)
                | Request::CancelQuery(_)
        ) {
            return Err(crate::invalid(
                "request is not a short foreground operation",
            ));
        }
        request.validate(&self.limits)?;
        let bytes = request_bytes(request, self.limits.json_bytes.saturating_sub(96))?;
        let j = self.limits.json_bytes;
        let response = match request {
            Request::ObservationsQuery(_) => j
                .checked_mul(6)
                .and_then(|n| {
                    n.checked_add(crate::cache::encoded_owner_bytes::<
                        crate::observation::RawObservationPage,
                    >() as u64)
                })
                .and_then(|n| n.checked_add(4096)),
            Request::RegistryDescribe(_) => j
                .checked_mul(6)
                .and_then(|n| {
                    n.checked_add(crate::cache::encoded_owner_bytes::<
                        crate::response::RawRegistryDescription,
                    >() as u64)
                })
                .and_then(|n| n.checked_add(4096)),
            _ => j.checked_mul(16).and_then(|n| n.checked_add(4096)),
        }
        .ok_or_else(|| crate::invalid("foreground response allowance overflow"))?;
        let identity = if let Request::RegistryDescribe(query) = request {
            query.registry_id.len() as u64
        } else {
            0
        };
        let need = bytes
            .checked_mul(8)
            .and_then(|n| n.checked_add(2048))
            .and_then(|n| n.checked_add(identity.checked_mul(2)?))
            .and_then(|n| n.checked_add(response))
            .and_then(|n| n.checked_add(scratch))
            .ok_or_else(|| crate::invalid("foreground allowance overflow"))?;
        let pool = self
            .tile_pool
            .as_ref()
            .ok_or_else(|| crate::invalid("tile pool is not configured"))?;
        if need > pool.replacement() {
            return Err(ViewError::new(
                ErrorKind::ResourceExhausted,
                "foreground replacement allowance is insufficient",
            ));
        }
        let transaction = pool.begin()?;
        let credit = if scratch == 0 {
            None
        } else {
            Some(transaction.budget().reserve(scratch)?)
        };
        self.submit_scoped(
            view.copied().or(self.display),
            request,
            false,
            Some(transaction),
            credit,
        )
    }
    /// Whether a completed foreground request still holds at least this much prepaid scratch.
    #[must_use]
    pub fn foreground_scratch_covers(&self, request: RequestId, bytes: u64) -> bool {
        self.tile_completed.as_ref().is_some_and(|slot| {
            slot.request == request
                && slot
                    .scratch
                    .as_ref()
                    .is_some_and(|credit| credit.bytes() >= bytes)
        })
    }
    /// Whether the shared foreground admission pool has been installed.
    #[must_use]
    pub fn foreground_pool_configured(&self) -> bool {
        self.tile_pool.is_some()
    }
    /// Whether foreground work or a terminal awaiting settlement owns the gate.
    #[must_use]
    pub fn foreground_busy(&self) -> bool {
        self.tile_pool.as_ref().is_some_and(TilePool::busy)
    }
    /// Unused resident allowance, excluding replacement headroom.
    #[must_use]
    pub fn foreground_resident_remaining(&self) -> Option<u64> {
        self.tile_pool.as_ref().map(TilePool::resident_remaining)
    }
    /// Whether dropping this exclusively held tile will refund this pool's credit.
    /// The caller must not clone or expose the tile between this check and dropping it.
    #[must_use]
    pub fn tile_has_reclaimable_credit(&self, tile: &mut ReplyHandle<TileReply>) -> bool {
        self.tile_pool
            .as_ref()
            .is_some_and(|pool| tile.guaranteed_reclaimable_bytes(pool.budget()) > 0)
    }
    /// Hold the foreground gate while performing bounded local scratch work.
    ///
    /// # Errors
    /// Reports contention or insufficient scratch allowance.
    pub fn begin_foreground_local_work(
        &self,
        bytes: u64,
    ) -> Result<ForegroundLocalWork, ViewError> {
        self.negotiated_limits()?;
        if let Some(pool) = &self.tile_pool {
            if bytes > pool.replacement() {
                return Err(ViewError::new(
                    ErrorKind::ResourceExhausted,
                    "local scratch exceeds foreground headroom",
                ));
            }
            let gate = pool.begin()?;
            let scratch = gate.budget().reserve(bytes)?;
            return Ok(ForegroundLocalWork {
                _scratch: scratch,
                _gate: Some(gate),
            });
        }
        Ok(ForegroundLocalWork {
            _scratch: self.budget.reserve(bytes)?,
            _gate: None,
        })
    }
    /// Release a terminal tile request after its response has been settled or dropped.
    ///
    /// # Errors
    /// Refuses an unknown request or unsettled pool ownership.
    pub fn finish_tile_pooled(&mut self, request: RequestId) -> Result<(), ViewError> {
        if self
            .tile_completed
            .as_ref()
            .is_none_or(|slot| slot.request != request)
        {
            return Err(crate::invalid("tile request is not awaiting settlement"));
        }
        self.cache.remove(request);
        if let Some(slot) = self.tile_completed.as_mut() {
            slot.scratch.take();
        }
        if !self
            .tile_pool
            .as_ref()
            .is_some_and(|pool| pool.can_settle(0))
        {
            return Err(ViewError::new(
                ErrorKind::ResourceExhausted,
                "tile pool remains above resident allowance",
            ));
        }
        self.tile_completed.take();
        Ok(())
    }
    /// Retry a terminal foreground settlement after temporary response aliases drop.
    ///
    /// # Errors
    /// Reports when externally retained owners still exceed the resident allowance.
    pub fn retry_foreground_settlement(&mut self) -> Result<(), ViewError> {
        match self.tile_completed.as_ref().map(|slot| slot.request) {
            Some(request) => self.finish_tile_pooled(request),
            None => Ok(()),
        }
    }
    /// Settle a tile after retiring actual internally held tile owners.
    ///
    /// # Errors
    /// Returns every retirement owner unchanged when settlement cannot be admitted.
    pub fn finish_tile_with_retirements(
        &mut self,
        request: RequestId,
        retired: Vec<ReplyHandle<TileReply>>,
    ) -> Result<(), (Vec<ReplyHandle<TileReply>>, ViewError)> {
        if self
            .tile_completed
            .as_ref()
            .is_none_or(|slot| slot.request != request)
        {
            return Err((
                retired,
                crate::invalid("tile request is not awaiting settlement"),
            ));
        }
        let Some(pool) = &self.tile_pool else {
            return Err((retired, crate::invalid("tile pool is not configured")));
        };
        let Some(bytes) = crate::cache::retirement_scratch_bytes(retired.len()) else {
            return Err((retired, crate::invalid("retirement scratch overflow")));
        };
        let scratch = match pool.budget().reserve(bytes) {
            Ok(credit) => credit,
            Err(error) => return Err((retired, error)),
        };
        let refund = match crate::cache::retirement_refund(&retired, pool.budget()) {
            Ok(refund) => refund,
            Err(error) => return Err((retired, error)),
        };
        let Some(refund_with_scratch) = refund.checked_add(bytes) else {
            return Err((retired, crate::invalid("retirement refund overflow")));
        };
        if !pool.can_settle(refund_with_scratch) {
            return Err((
                retired,
                ViewError::new(
                    ErrorKind::ResourceExhausted,
                    "tile pool remains above resident allowance",
                ),
            ));
        }
        self.cache.remove(request);
        if let Some(slot) = self.tile_completed.as_mut() {
            slot.scratch.take();
        }
        drop(retired);
        drop(scratch);
        // This is the commit point. The terminal gate and exclusive Client
        // borrow prevent new pool allocations; the decoder retired this
        // request before delivering its terminal. Other owners can only drop
        // credits. The refund included only fully owned same-pool credits, so
        // the preflight remains a conservative bound after these drops.
        debug_assert!(pool.can_settle(0), "retirement preflight invariant");
        self.tile_completed.take();
        Ok(())
    }
    /// Check whether actual held tile aliases guarantee a refund in this pool.
    /// Callers must not expose or clone the checked owners before settlement.
    ///
    /// # Errors
    /// Refuses unavailable scratch or invalid accounting.
    pub fn tile_retirements_reclaimable(
        &self,
        retired: &[ReplyHandle<TileReply>],
    ) -> Result<bool, ViewError> {
        let pool = self
            .tile_pool
            .as_ref()
            .ok_or_else(|| crate::invalid("tile pool is not configured"))?;
        let bytes = crate::cache::retirement_scratch_bytes(retired.len())
            .ok_or_else(|| crate::invalid("retirement scratch overflow"))?;
        let _scratch = pool.budget().reserve(bytes)?;
        Ok(crate::cache::retirement_refund(retired, pool.budget())? > 0)
    }
    fn submit_class(&mut self, request: &Request, prefetch: bool) -> Result<RequestId, ViewError> {
        self.submit_scoped(self.display, request, prefetch, None, None)
    }
    #[allow(
        clippy::too_many_lines,
        reason = "one bounded admission transaction publishes prepaid wire and exact scope together"
    )]
    fn submit_scoped(
        &mut self,
        view: Option<DisplayRequest>,
        request: &Request,
        prefetch: bool,
        tile_transaction: Option<TileTransaction>,
        foreground_scratch: Option<crate::cache::Credit>,
    ) -> Result<RequestId, ViewError> {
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
        let query_view = if !matches!(request, Request::RenewLease(_) | Request::ReleaseLease(_))
            && let Some(key) = decode::request_key(request)
        {
            let view = view.ok_or_else(|| {
                ViewError::new(ErrorKind::LeaseExpired, "no displayed lease").with_key(key)
            })?;
            if self
                .lease_records
                .iter()
                .flatten()
                .all(|record| record.view != Some(view))
                || view.connection != self.connection
            {
                return Err(ViewError::new(
                    ErrorKind::StaleView,
                    "view token is not owned by client",
                )
                .with_key(key));
            }
            if !self.view_is_valid(&view) {
                return Err(
                    ViewError::new(ErrorKind::LeaseExpired, "displayed lease expired")
                        .with_key(key),
                );
            }
            if key != view.key || request_lease(request).is_some_and(|lease| lease != view.lease) {
                return Err(ViewError::new(
                    ErrorKind::StaleView,
                    "request does not match displayed lease",
                )
                .with_key(key));
            }
            Some(view)
        } else {
            None
        };
        let tile = matches!(request, Request::TileQuery(_));
        if (self.pending.len() as u64)
            .saturating_add(self.shared.internal_ordinary.load(Ordering::Acquire))
            >= self.limits.requests_per_client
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
        let engine = matches!(
            request,
            Request::CommandRequest(_) | Request::Undo(_) | Request::Redo(_)
        );
        let lease_control = matches!(request, Request::RenewLease(_) | Request::ReleaseLease(_));
        let lease_response_budget = if lease_control {
            let lane = self
                .shared
                .lease_budget
                .try_lock()
                .map_err(|_| ViewError::new(ErrorKind::Busy, "lease lane is busy"))?
                .clone();
            let request_allowance = bytes
                .checked_mul(8)
                .and_then(|n| n.checked_add(2048))
                .ok_or_else(|| crate::invalid("lease request allowance overflow"))?;
            lane.map(|lane| {
                let response = self
                    .limits
                    .json_bytes
                    .checked_mul(16)
                    .and_then(|n| n.checked_add(4096))
                    .and_then(|n| n.checked_add(request_allowance))
                    .ok_or_else(|| crate::invalid("lease response allowance overflow"))?;
                lane.partition_accounted(response)
            })
            .transpose()?
        } else {
            None
        };
        let command_response_budget = if engine {
            self.command_budget
                .as_ref()
                .map(|lane| {
                    lane.partition_accounted(worker::command_response_allowance(&self.limits)?)
                })
                .transpose()?
        } else {
            None
        };
        let credit = if let Some(transaction) = tile_transaction.as_ref() {
            let identity = if let Request::RegistryDescribe(query) = request {
                query.registry_id.len() as u64
            } else {
                0
            };
            let bytes = bytes
                .checked_mul(8)
                .and_then(|n| n.checked_add(2048))
                .and_then(|n| n.checked_add(identity))
                .ok_or_else(|| crate::invalid("foreground request allowance overflow"))?;
            transaction.budget().reserve(bytes)?
        } else if let Some(lane) = lease_response_budget.as_ref() {
            let bytes = bytes
                .checked_mul(8)
                .and_then(|n| n.checked_add(2048))
                .ok_or_else(|| crate::invalid("lease request allowance overflow"))?;
            lane.reserve(bytes)?
        } else if engine && let Some(lane) = self.command_budget.as_ref() {
            let bytes = bytes
                .checked_mul(8)
                .and_then(|n| n.checked_add(2048))
                .ok_or_else(|| crate::invalid("command request allowance overflow"))?;
            lane.reserve(bytes)?
        } else {
            self.reserve_request(bytes, request)?
        };
        let mut queue = self.shared.try_queue()?;
        if queue.commands.len() as u64 >= self.limits.requests_per_client
            || (self.pending.len() as u64)
                .saturating_add(self.shared.internal_ordinary.load(Ordering::Acquire))
                >= self.limits.requests_per_client
        {
            return Err(ViewError::new(
                ErrorKind::ResourceExhausted,
                "client command queue is full",
            ));
        }
        let id = RequestId(queue.next);
        let wire = worker::encode_request(id, request, &self.limits)?;
        let next = queue
            .next
            .checked_add(1)
            .ok_or_else(|| ViewError::new(ErrorKind::ResourceExhausted, "request IDs exhausted"))?;
        let cancelled = Arc::new(AtomicBool::new(false));
        let release = matches!(request, Request::ReleaseLease(_));
        let at = Instant::now();
        let scope =
            if matches!(request, Request::AcquireLatest(_)) {
                let mut leases = self.shared.leases.try_lock().map_err(|_| {
                    ViewError::new(ErrorKind::Busy, "client lease admission is busy")
                })?;
                if leases
                    .records
                    .iter()
                    .flatten()
                    .any(|record| record.role == LeaseRole::Acquiring)
                {
                    return Err(ViewError::new(
                        ErrorKind::Busy,
                        "view acquisition is already pending",
                    ));
                }
                if leases.records.iter().flatten().count() as u64
                    >= self.limits.lease_per_client.min(2)
                {
                    return Err(ViewError::new(
                        ErrorKind::ResourceExhausted,
                        "client lease limit reached",
                    ));
                }
                let index = leases
                    .records
                    .iter()
                    .position(Option::is_none)
                    .ok_or_else(|| {
                        ViewError::new(ErrorKind::ResourceExhausted, "client lease limit reached")
                    })?;
                leases.records[index] = Some(LeaseRecord {
                    acquisition: id.0,
                    lease: None,
                    role: LeaseRole::Acquiring,
                    valid: false,
                    deadline: at,
                    next_renew: at,
                    next_release: at,
                    release_pending: false,
                    renewal_pending: false,
                    acquisition_cancelled: cancelled.clone(),
                });
                self.lease_records[index] = Some(CallerLease {
                    acquisition: id.0,
                    lease: None,
                    view: None,
                    role: LeaseRole::Acquiring,
                });
                RequestScope::Acquire(id.0)
            } else if let Request::RenewLease(q) = request {
                let mut leases = self.shared.leases.try_lock().map_err(|_| {
                    ViewError::new(ErrorKind::Busy, "client lease admission is busy")
                })?;
                let record = leases
                    .records
                    .iter_mut()
                    .flatten()
                    .find(|record| {
                        record
                            .lease
                            .as_ref()
                            .is_some_and(|lease| lease.lease == q.lease && lease.key == q.key)
                    })
                    .ok_or_else(|| {
                        ViewError::new(ErrorKind::LeaseExpired, "lease is not owned by client")
                            .with_key(q.key)
                    })?;
                if !record.valid || at >= record.deadline {
                    return Err(
                        ViewError::new(ErrorKind::LeaseExpired, "lease expired").with_key(q.key)
                    );
                }
                if record.renewal_pending {
                    return Err(ViewError::new(
                        ErrorKind::Busy,
                        "lease renewal is already pending",
                    ));
                }
                if self.shared.live_renewal.load(Ordering::Acquire) != 0 {
                    return Err(ViewError::new(
                        ErrorKind::Busy,
                        "a lease renewal is already pending",
                    ));
                }
                record.renewal_pending = true;
                self.shared
                    .live_renewal
                    .store(record.acquisition, Ordering::Release);
                RequestScope::Lease(
                    record
                        .identity()
                        .ok_or_else(|| crate::invalid("missing lease identity"))?,
                )
            } else if let Request::ReleaseLease(q) = request {
                let mut leases = self.shared.leases.try_lock().map_err(|_| {
                    ViewError::new(ErrorKind::Busy, "client lease admission is busy")
                })?;
                let record = leases
                    .records
                    .iter_mut()
                    .flatten()
                    .find(|record| {
                        record
                            .lease
                            .as_ref()
                            .is_some_and(|lease| lease.lease == q.lease && lease.key == q.key)
                    })
                    .ok_or_else(|| {
                        ViewError::new(ErrorKind::LeaseExpired, "lease is not owned by client")
                            .with_key(q.key)
                    })?;
                if record.release_pending {
                    return Err(ViewError::new(
                        ErrorKind::Busy,
                        "lease release is already pending",
                    ));
                }
                record.release_pending = true;
                RequestScope::Lease(
                    record
                        .identity()
                        .ok_or_else(|| crate::invalid("missing lease identity"))?,
                )
            } else if let Some(view) = query_view {
                RequestScope::Display(view)
            } else if matches!(request, Request::CommandRequest(_)) {
                RequestScope::Engine
            } else {
                RequestScope::Session
            };
        queue.next = next;
        let command = Command {
            id,
            expectation: decode::Expectation::from_request(request),
            wire,
            response_budget: tile_transaction
                .as_ref()
                .map(|transaction| transaction.budget().clone())
                .or(command_response_budget)
                .or(lease_response_budget),
            stamp: Stamp {
                connection: self.connection,
                generation: match scope {
                    RequestScope::Display(view) => view.generation,
                    _ => 0,
                },
                request: id.0,
            },
            cancelled: cancelled.clone(),
            credit,
            scope,
            started: at,
        };
        queue.commands.push_back(command);
        #[cfg(feature = "review-metrics")]
        if matches!(request, Request::TileQuery(_)) {
            review_add(&self.shared.review.tile_requests, 1);
        }
        self.pending.insert(
            id,
            Pending {
                cancelled,
                tile,
                prefetch,
                release,
                scope,
                tile_transaction,
                foreground_scratch,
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
        self.cache.remove(request);
        self.shared.notify_worker();
    }
    #[allow(
        clippy::needless_pass_by_value,
        reason = "preserve the frozen-reader API shared with owned staging"
    )]
    pub fn begin_view(&mut self, lease: Lease) -> DisplayRequest {
        let fallback = DisplayRequest {
            connection: self.connection,
            lease: lease.lease,
            generation: 0,
            key: lease.key,
        };
        let Some(generation) = self.generation.checked_add(1) else {
            self.closed = true;
            self.ready = false;
            self.shared.stop.store(true, Ordering::Release);
            self.shared.notify_worker();
            return fallback;
        };
        if self.closed
            || !self.ready
            || self
                .lease_records
                .iter()
                .flatten()
                .any(|record| record.role == LeaseRole::Candidate)
        {
            return fallback;
        }
        let Some(index) = self.lease_records.iter().position(|record| {
            record.as_ref().is_some_and(|record| {
                record.lease.as_ref() == Some(&lease)
                    && matches!(record.role, LeaseRole::Held | LeaseRole::Displayed)
            })
        }) else {
            return fallback;
        };
        let view = DisplayRequest {
            connection: self.connection,
            lease: lease.lease,
            generation,
            key: lease.key,
        };
        let old = self.display;
        for (slot, record) in self.lease_records.iter_mut().enumerate() {
            if let Some(record) = record {
                if slot == index {
                    record.role = LeaseRole::Displayed;
                    record.view = Some(view);
                } else if old.is_some() && record.view == old {
                    record.role = LeaseRole::Retiring;
                    self.shared.signals[slot]
                        .retire
                        .store(record.acquisition, Ordering::Release);
                }
            }
        }
        self.generation = generation;
        self.display = Some(view);
        if let Some(old) = old {
            self.invalidate_view(old);
        }
        view
    }
    /// Bind an acquired owned lease to a candidate without changing the display.
    /// # Errors
    /// Refuses stale ownership, expired leases, a second candidate or exhausted identities.
    #[allow(
        clippy::needless_pass_by_value,
        reason = "staging consumes caller intent while validating the admitted owned receipt"
    )]
    pub fn stage_view(&mut self, lease: Lease) -> Result<DisplayRequest, ViewError> {
        let generation = self.generation.checked_add(1).ok_or_else(|| {
            ViewError::new(
                ErrorKind::ResourceExhausted,
                "display generations exhausted",
            )
        })?;
        if self.closed || !self.ready {
            return Err(ViewError::new(
                ErrorKind::Unavailable,
                "local client handshake is not ready",
            ));
        }
        if self
            .lease_records
            .iter()
            .flatten()
            .any(|record| record.role == LeaseRole::Candidate)
        {
            return Err(ViewError::new(
                ErrorKind::Busy,
                "a candidate view is already staged",
            ));
        }
        let index = self
            .lease_records
            .iter()
            .position(|record| {
                record.as_ref().is_some_and(|record| {
                    record.lease.as_ref() == Some(&lease) && record.role == LeaseRole::Held
                })
            })
            .ok_or_else(|| {
                ViewError::new(
                    ErrorKind::StaleView,
                    "lease is not an acquired unstaged client lease",
                )
                .with_key(lease.key)
            })?;
        let record = self.lease_records[index]
            .as_mut()
            .ok_or_else(|| crate::invalid("missing acquired lease record"))?;
        if !self.shared.signals[index].usable(
            record.acquisition,
            self.shared.started.elapsed().as_millis(),
        ) {
            return Err(
                ViewError::new(ErrorKind::LeaseExpired, "acquired lease expired")
                    .with_key(lease.key),
            );
        }
        let view = DisplayRequest {
            connection: self.connection,
            lease: lease.lease,
            generation,
            key: lease.key,
        };
        record.view = Some(view);
        record.role = LeaseRole::Candidate;
        self.generation = generation;
        Ok(view)
    }
    /// Submit a view query or lease control under its exact live token.
    /// # Errors
    /// Refuses mismatched identities, expired scopes and ordinary admission exhaustion.
    pub fn submit_view(
        &mut self,
        view: &DisplayRequest,
        request: &Request,
    ) -> Result<RequestId, ViewError> {
        if !matches!(request, Request::RenewLease(_) | Request::ReleaseLease(_))
            && decode::request_key(request).is_none()
        {
            return Err(crate::invalid("submit_view requires a view query"));
        }
        if !self.view_is_valid(view) {
            return Err(
                ViewError::new(ErrorKind::LeaseExpired, "view token is not valid")
                    .with_key(view.key),
            );
        }
        let control = match request {
            Request::RenewLease(query) => Some((query.lease, query.key)),
            Request::ReleaseLease(query) => Some((query.lease, query.key)),
            _ => None,
        };
        if let Some((lease, key)) = control
            && (lease != view.lease || key != view.key)
        {
            return Err(ViewError::new(
                ErrorKind::StaleView,
                "lease control does not match view token",
            )
            .with_key(key));
        }
        if self.tile_pool.is_some() && is_foreground(request) {
            return self.submit_foreground(Some(view), request, 0);
        }
        self.submit_scoped(Some(*view), request, false, None, None)
    }
    /// Promote a complete candidate and defer exact release of the previous display.
    /// # Errors
    /// Refuses an invalid candidate or a busy fixed-state ledger.
    pub fn promote_view(&mut self, candidate: &DisplayRequest) -> Result<(), ViewError> {
        self.change_candidate(candidate, true)
    }
    /// Invalidate only a candidate and defer its exact release.
    /// # Errors
    /// Refuses an unknown candidate or a busy fixed-state ledger.
    pub fn abandon_view(&mut self, candidate: &DisplayRequest) -> Result<(), ViewError> {
        self.change_candidate(candidate, false)
    }
    fn change_candidate(
        &mut self,
        candidate: &DisplayRequest,
        promote: bool,
    ) -> Result<(), ViewError> {
        let index = self
            .lease_records
            .iter()
            .position(|slot| {
                slot.as_ref().is_some_and(|record| {
                    record.view.as_ref() == Some(candidate)
                        && record.role == LeaseRole::Candidate
                        && candidate.connection == self.connection
                })
            })
            .ok_or_else(|| {
                ViewError::new(
                    ErrorKind::StaleView,
                    "candidate view is not owned by client",
                )
                .with_key(candidate.key)
            })?;
        if promote && !self.view_is_valid(candidate) {
            return Err(
                ViewError::new(ErrorKind::LeaseExpired, "candidate view expired")
                    .with_key(candidate.key),
            );
        }
        let invalidated = if promote {
            self.display
        } else {
            Some(*candidate)
        };
        for (slot, record) in self.lease_records.iter_mut().enumerate() {
            if let Some(record) = record {
                if slot == index && promote {
                    record.role = LeaseRole::Displayed;
                } else if invalidated.is_some() && record.view == invalidated {
                    record.role = LeaseRole::Retiring;
                    self.shared.signals[slot]
                        .retire
                        .store(record.acquisition, Ordering::Release);
                }
            }
        }
        if let Some(view) = invalidated {
            self.invalidate_view(view);
        }
        if promote {
            self.display = Some(*candidate);
        }
        Ok(())
    }
    fn invalidate_view(&mut self, view: DisplayRequest) {
        for pending in self.pending.values() {
            if matches!(pending.scope, RequestScope::Display(scope) if scope == view) {
                pending.cancelled.store(true, Ordering::Release);
            }
        }
        self.cache
            .remove_generation(view.connection, view.generation);
        self.shared.notify_worker();
    }
    #[must_use]
    pub fn view_is_valid(&self, view: &DisplayRequest) -> bool {
        !self.closed
            && view.connection == self.connection
            && self.lease_records.iter().enumerate().any(|(slot, record)| {
                record.as_ref().is_some_and(|record| {
                    record.view.as_ref() == Some(view)
                        && matches!(record.role, LeaseRole::Displayed | LeaseRole::Candidate)
                        && self.shared.signals[slot].usable(
                            record.acquisition,
                            self.shared.started.elapsed().as_millis(),
                        )
                })
            })
    }
    #[must_use]
    pub fn accept(&self, display: &DisplayRequest, request: RequestId, reply: &ViewReply) -> bool {
        let stamp = reply.stamp();
        !self.closed
            && self.view_is_valid(display)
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
    /// Validate a charged failure against the exact displayed authority.
    #[must_use]
    pub fn accept_error(
        &self,
        display: &DisplayRequest,
        request: RequestId,
        error: &ClientError,
    ) -> bool {
        !self.closed
            && self.view_is_valid(display)
            && error.stamp()
                == Stamp {
                    connection: self.connection,
                    generation: display.generation,
                    request: request.0,
                }
            && error.key.is_none_or(|key| key == display.key)
            && !self
                .pending
                .get(&request)
                .is_some_and(|p| p.cancelled.load(Ordering::Acquire))
    }
    /// Drains at most one bounded queue snapshot. No transport work occurs here.
    #[allow(
        clippy::too_many_lines,
        reason = "one bounded event snapshot preserves acquisition, scope and terminal ownership together"
    )]
    pub fn poll(&mut self) -> Vec<ClientEvent> {
        let expired = self.lease_records.each_ref().map(|record| {
            record
                .as_ref()
                .and_then(|record| record.view)
                .filter(|view| !self.view_is_valid(view))
        });
        for view in expired.into_iter().flatten() {
            self.invalidate_view(view);
        }
        for (slot, record) in self.lease_records.iter_mut().enumerate() {
            if record.as_ref().is_some_and(|record| {
                record.lease.is_some()
                    && self.shared.signals[slot]
                        .incarnation
                        .load(Ordering::Acquire)
                        != record.acquisition
            }) {
                *record = None;
            }
        }
        let mut out = Vec::new();
        let mut drained = false;
        for _ in 0..self.limits.requests_per_client.saturating_add(1) {
            let event = match self.events.try_recv() {
                Ok(e) => e,
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
            };
            drained = true;
            match &event {
                ClientEvent::Response { request, reply } => {
                    let mut pending = self.pending.remove(request);
                    if let Some(RequestScope::Acquire(acquisition)) =
                        pending.as_ref().map(|pending| pending.scope)
                    {
                        for (slot, record) in self.lease_records.iter_mut().enumerate() {
                            if record
                                .as_ref()
                                .is_some_and(|record| record.acquisition == acquisition)
                            {
                                if let Ok(ViewReply::Lease(lease)) = reply {
                                    if let Some(record) = record {
                                        record.lease = Some((**lease).clone());
                                        let cancelled = pending.as_ref().is_some_and(|pending| {
                                            pending.cancelled.load(Ordering::Acquire)
                                        });
                                        record.role = if cancelled {
                                            LeaseRole::Retiring
                                        } else {
                                            LeaseRole::Held
                                        };
                                        if cancelled {
                                            self.shared.signals[slot]
                                                .retire
                                                .store(acquisition, Ordering::Release);
                                        }
                                    }
                                } else {
                                    *record = None;
                                }
                                break;
                            }
                        }
                    }
                    if let Some(RequestScope::Acquire(acquisition)) =
                        pending.as_ref().map(|pending| pending.scope)
                        && reply.is_err()
                        && let Ok(mut ledger) = self.shared.leases.try_lock()
                    {
                        for slot in &mut ledger.records {
                            if slot.as_ref().is_some_and(|record| {
                                record.acquisition == acquisition
                                    && record.role == LeaseRole::Acquiring
                            }) {
                                *slot = None;
                            }
                        }
                    }
                    let cancelled = pending
                        .as_ref()
                        .is_some_and(|p| p.cancelled.load(Ordering::Acquire));
                    let command = pending
                        .as_ref()
                        .is_some_and(|p| matches!(p.scope, RequestScope::Engine));
                    if let Some(pending) = &pending
                        && pending.release
                        && (reply.is_ok()
                            || reply
                                .as_ref()
                                .is_err_and(|error| error.kind == ErrorKind::LeaseExpired))
                        && let RequestScope::Lease(target) = pending.scope
                    {
                        for slot in &mut self.lease_records {
                            if slot
                                .as_ref()
                                .is_some_and(|record| record.acquisition == target.acquisition)
                            {
                                *slot = None;
                            }
                        }
                        if let Some(view) = self
                            .display
                            .filter(|view| view.lease == target.lease && view.key == target.key)
                        {
                            self.invalidate_view(view);
                            self.display = None;
                        }
                    }
                    if cancelled && !command {
                        continue;
                    }
                    if let Some(transaction) =
                        pending.as_mut().and_then(|p| p.tile_transaction.take())
                    {
                        let scratch = pending.as_mut().and_then(|p| p.foreground_scratch.take());
                        self.tile_completed = Some(ForegroundCompleted {
                            request: *request,
                            _transaction: transaction,
                            scratch,
                        });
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
                        && let Some(RequestScope::Display(view)) =
                            pending.as_ref().map(|pending| pending.scope)
                        && self.view_is_valid(&view)
                    {
                        self.cache.insert(*request, value.clone());
                    }
                    if let Err(error) = reply
                        && error.kind == ErrorKind::LeaseExpired
                        && let Some(RequestScope::Display(view)) =
                            pending.as_ref().map(|pending| pending.scope)
                    {
                        self.invalidate_view(view);
                    }
                }
                ClientEvent::Disconnected(_) => {
                    self.closed = true;
                    self.ready = false;
                    self.cache.clear();
                    self.display = None;
                    self.lease_records = [None, None];
                    self.tile_completed = None;
                    for pending in self.pending.values_mut() {
                        pending.tile_transaction.take();
                    }
                }
            }
            out.push(event);
        }
        if drained {
            self.shared.notify_worker();
        }
        out
    }
    #[must_use]
    pub fn cached(&self, request: RequestId) -> Option<ViewReply> {
        let reply = self.cache.get(request)?;
        let stamp = reply.stamp();
        let valid = !self.closed
            && self
                .lease_records
                .iter()
                .flatten()
                .filter_map(|record| record.view)
                .any(|view| {
                    view.connection == stamp.connection
                        && view.generation == stamp.generation
                        && self.view_is_valid(&view)
                });
        valid.then_some(reply)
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
    /// Whether all caller-submitted work has reached physical completion.
    #[must_use]
    pub fn foreground_install_ready(&self) -> bool {
        self.pending.is_empty()
    }
    /// Root-ledger bytes needed in addition to the pool's usable bytes.
    ///
    /// # Errors
    /// Refuses an unrepresentable allocation layout.
    pub fn foreground_pool_overhead() -> Result<u64, ViewError> {
        TilePool::overhead()
    }
    /// Scratch needed to validate a retirement bag with this many aliases.
    ///
    /// # Errors
    /// Refuses an unrepresentable collection layout.
    pub fn tile_retirement_scratch(count: usize) -> Result<u64, ViewError> {
        crate::cache::retirement_scratch_bytes(count)
            .ok_or_else(|| crate::invalid("retirement scratch overflow"))
    }
}
impl Drop for Client {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        self.shared.notify_worker();
    }
}
/// Keeps admitted local scratch and the serialized foreground gate alive.
pub struct ForegroundLocalWork {
    // Return scratch credit before releasing the gate.
    _scratch: crate::cache::Credit,
    _gate: Option<TileTransaction>,
}
fn is_foreground(request: &Request) -> bool {
    !matches!(
        request,
        Request::Hello(_)
            | Request::RenewLease(_)
            | Request::ReleaseLease(_)
            | Request::CommandRequest(_)
            | Request::Undo(_)
            | Request::Redo(_)
            | Request::CancelCommand(_)
            | Request::CancelQuery(_)
    )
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

fn request_lease(request: &Request) -> Option<crate::LeaseId> {
    match request {
        Request::TileQuery(q) => Some(q.lease),
        Request::PropertiesQuery(q) => Some(q.lease),
        Request::HierarchyQuery(q) => Some(q.lease),
        Request::SearchQuery(q) => Some(q.lease),
        Request::NetQuery(q) => Some(q.lease),
        Request::TimingQuery(q) => Some(q.lease),
        Request::HistoryQuery(q) => Some(q.lease),
        Request::RenewLease(q) => Some(q.lease),
        Request::ReleaseLease(q) => Some(q.lease),
        _ => None,
    }
}
fn bookkeeping_bytes(limits: &Limits) -> Result<u64, ViewError> {
    limits
        .requests_per_client
        .checked_add(1)
        .and_then(|n| {
            n.checked_mul(
                limits
                    .string_bytes
                    .checked_mul(4)?
                    .checked_add(4096)?
                    .checked_add(
                        u64::try_from(
                            std::mem::size_of::<Command>()
                                + std::mem::size_of::<Pending>()
                                + worker::flight_bytes(),
                        )
                        .ok()?,
                    )?,
            )
        })
        .and_then(|n| n.checked_add(4096))
        .and_then(|n| {
            n.checked_add(
                u64::try_from(
                    std::mem::size_of::<Shared>()
                        + std::mem::size_of::<Client>()
                        + std::mem::size_of::<ResponseDecoder>()
                        + 4 * std::mem::size_of::<usize>(),
                )
                .ok()?,
            )
        })
        .ok_or_else(|| crate::invalid("client bookkeeping allowance overflow"))
}

#[cfg(test)]
fn fixture_record(lease: Lease) -> LeaseRecord {
    let at = Instant::now();
    LeaseRecord {
        acquisition: lease.lease.0,
        deadline: at + Duration::from_millis(lease.idle_ms),
        next_renew: at + Duration::from_secs(20),
        next_release: at,
        lease: Some(lease),
        role: LeaseRole::Held,
        valid: true,
        release_pending: false,
        renewal_pending: false,
        acquisition_cancelled: Arc::new(AtomicBool::new(false)),
    }
}
#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    reason = "test fixture owns both sides of a correlated acquired response"
)]
fn fixture_install(client: &mut Client, slot: usize, lease: Lease) {
    let mut record = fixture_record(lease.clone());
    record.acquisition = client.generation.saturating_add(100 + slot as u64);
    client.shared.signals[slot]
        .incarnation
        .store(0, Ordering::Release);
    client.shared.signals[slot].publish(&record, client.shared.started);
    client.lease_records[slot] = Some(CallerLease {
        acquisition: record.acquisition,
        lease: Some(lease),
        view: None,
        role: LeaseRole::Held,
    });
    client.shared.leases.lock().unwrap().records[slot] = Some(record);
}
#[cfg(test)]
fn fixture_deadline(client: &Client) -> Instant {
    client
        .shared
        .leases
        .lock()
        .unwrap()
        .records
        .iter()
        .flatten()
        .find(|record| {
            record
                .lease
                .as_ref()
                .is_some_and(|lease| lease.lease == crate::LeaseId(7))
        })
        .unwrap()
        .deadline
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
    #[test]
    fn wake_after_refused_queue_guard_unlocks() {
        let (mut client, _) = fixture(Limits::default());
        Arc::get_mut(&mut client.shared).unwrap().worker_wake = Some(WorkerWake::new().unwrap());
        let shared = client.shared.clone();
        let wake = shared.worker_wake.as_ref().unwrap();
        let guard = shared.try_queue().unwrap();
        let mut token = [0_u8; 1];
        assert_eq!(
            wake.receiver.recv(&mut token).unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        assert!(shared.queue.try_lock().is_err());
        drop(guard);
        assert!(shared.queue.try_lock().is_ok());
        assert_eq!(wake.receiver.recv(&mut token).unwrap(), 1);
    }
    #[test]
    fn saturated_worker_wake_remains_usable_after_drain() {
        let wake = WorkerWake::new().unwrap();
        let mut full = false;
        #[cfg(target_vendor = "apple")]
        let flags = rustix::net::SendFlags::empty();
        #[cfg(not(target_vendor = "apple"))]
        let flags = rustix::net::SendFlags::NOSIGNAL;
        for _ in 0..65_536 {
            match rustix::net::send(&wake.sender, &[1], flags) {
                Ok(1) => {}
                Err(rustix::io::Errno::AGAIN | rustix::io::Errno::NOBUFS) => {
                    full = true;
                    break;
                }
                result => panic!("unexpected datagram send: {result:?}"),
            }
        }
        assert!(full, "notification buffer did not reach its bounded limit");
        wake.notify();
        let mut token = [0_u8; 1];
        loop {
            match wake.receiver.recv(&mut token) {
                Ok(1) => {}
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
                result => panic!("unexpected datagram receive: {result:?}"),
            }
        }
        wake.notify();
        assert_eq!(wake.receiver.recv(&mut token).unwrap(), 1);
    }
    #[test]
    fn cancel_event_drain_and_drop_notify_worker() {
        let (mut client, events) = fixture(Limits::default());
        Arc::get_mut(&mut client.shared).unwrap().worker_wake = Some(WorkerWake::new().unwrap());
        let shared = client.shared.clone();
        let wake = shared.worker_wake.as_ref().unwrap();
        let mut token = [0_u8; 1];
        client.cancel(RequestId(123));
        assert_eq!(wake.receiver.recv(&mut token).unwrap(), 1);
        let error = terminal_error(
            ViewError::new(ErrorKind::Unavailable, "test disconnect"),
            &shared,
            client.connection,
        );
        events.send(ClientEvent::Disconnected(error)).unwrap();
        assert_eq!(client.poll().len(), 1);
        assert_eq!(wake.receiver.recv(&mut token).unwrap(), 1);
        drop(client);
        assert_eq!(wake.receiver.recv(&mut token).unwrap(), 1);
    }
    use crate::{
        LeaseId, ObjectId, ObjectKind, SessionId,
        request::{AcquireLatest, PropertiesQuery},
        response::Property,
    };
    #[test]
    fn retirement_bag_refuses_external_tile_or_metadata_and_restores_owners() {
        let (mut client, _) = fixture(Limits::default());
        client.configure_tile_pool(10_000, 100_000).unwrap();
        let pool = client.tile_pool.as_ref().unwrap().budget().clone();
        let transaction = client.tile_pool.as_ref().unwrap().begin().unwrap();
        let id = RequestId(123);
        client.tile_completed = Some(ForegroundCompleted {
            request: id,
            _transaction: transaction,
            scratch: None,
        });
        let metadata = ReplyHandle::new(
            QueryResult {
                key: key(),
                data: TileMetadata {
                    tile_id: 7,
                    unavailable_layers: vec![],
                    technology_layers: vec![],
                },
                truncated: false,
                next: None,
            },
            pool.reserve(1_000).unwrap(),
            Stamp::default(),
        );
        let tile = ReplyHandle::new(
            TileReply {
                metadata,
                tile: crate::tile::Tile {
                    key: key(),
                    tile_id: 7,
                    lod: 2,
                    records: vec![],
                    label_pool: vec![],
                },
            },
            pool.reserve(8_000).unwrap(),
            Stamp::default(),
        );
        let candidate = pool.reserve(9_500).unwrap();
        let pinned = tile.clone();
        let before = pool.used();
        let (retired, error) = client
            .finish_tile_with_retirements(id, vec![tile.clone(), tile])
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::ResourceExhausted);
        assert_eq!(retired.len(), 2);
        assert!(std::ptr::eq(
            std::ptr::from_ref(&*retired[0]),
            std::ptr::from_ref(&*retired[1])
        ));
        assert_eq!(pool.used(), before);
        assert!(client.foreground_busy());
        drop(pinned);
        let external_metadata = retired[0].metadata.clone();
        let (retired, error) = client
            .finish_tile_with_retirements(id, retired)
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::ResourceExhausted);
        assert_eq!(pool.used(), before);
        assert!(client.foreground_busy());
        drop(external_metadata);
        assert!(client.finish_tile_with_retirements(id, retired).is_ok());
        assert!(!client.foreground_busy());
        assert_eq!(pool.used(), 9_500);
        drop(candidate);
    }
    #[test]
    fn foreground_local_scratch_waits_for_gate_and_releases_it() {
        let (mut client, tx) = fixture(Limits {
            json_bytes: 1024,
            frame_bytes: 65536,
            tile_label_bytes: 1,
            ..Limits::default()
        });
        client.configure_tile_pool(100_000, 100_000).unwrap();
        let request = Request::SessionStatus(crate::request::SessionStatus {});
        let id = client.submit_foreground(None, &request, 0).unwrap();
        assert_eq!(
            client
                .begin_foreground_local_work(20_000)
                .err()
                .unwrap()
                .kind,
            ErrorKind::Busy
        );
        let error = terminal_error(
            ViewError::new(ErrorKind::Unavailable, "status"),
            &client.shared,
            client.connection,
        );
        tx.send(ClientEvent::Response {
            request: id,
            reply: Err(error),
        })
        .unwrap();
        drop(client.poll());
        client.finish_tile_pooled(id).unwrap();
        let guard = client.begin_foreground_local_work(20_000).unwrap();
        assert_eq!(
            client
                .submit_foreground(None, &request, 0)
                .unwrap_err()
                .kind,
            ErrorKind::Busy
        );
        drop(guard);
        assert!(client.submit_foreground(None, &request, 0).is_ok());
    }
    #[test]
    fn command_lane_admits_a_new_command_with_a_retained_previous_terminal() {
        let (mut client, _) = fixture(Limits::default());
        begin(&mut client, lease(key()));
        let before = client.retained_bytes();
        assert_eq!(
            client
                .configure_protected_lanes(20_000_000, 10_000_000)
                .unwrap_err()
                .kind,
            ErrorKind::ResourceExhausted
        );
        assert_eq!(client.retained_bytes(), before);
        client
            .configure_protected_lanes(20_000_000, 17_000_000)
            .unwrap();
        let lane = client.command_budget.as_ref().unwrap().clone();
        let retained = lane
            .partition_accounted(worker::command_response_allowance(&client.limits).unwrap())
            .unwrap();
        let request = Request::CommandRequest(crate::request::CommandRequest {
            expected: key(),
            registry_id: "db.stats".into(),
            params: serde_json::json!({}),
            knob_overrides: BTreeMap::new(),
        });
        assert!(client.submit(&request).is_ok());
        drop(retained);
    }
    #[test]
    fn foreground_gate_serializes_status_and_tile_work() {
        use crate::request::{LayerKind, TileBounds, TileQuery};
        use sc_core::geom::{Point, Rect};
        let (mut client, tx) = fixture(Limits {
            json_bytes: 1024,
            frame_bytes: 65536,
            tile_label_bytes: 1,
            ..Limits::default()
        });
        let display = begin(&mut client, lease(key()));
        client.configure_tile_pool(100_000, 100_000).unwrap();
        let status = Request::SessionStatus(crate::request::SessionStatus {});
        let first = client.submit_foreground(None, &status, 0).unwrap();
        let query = Request::TileQuery(TileQuery {
            lease: display.lease,
            key: display.key,
            rect: Rect::new(Point { x: 0, y: 0 }, Point { x: 10, y: 10 }),
            lod: 2,
            min_area: 0,
            bounds: TileBounds::Source,
            layers: vec![LayerKind::Instances],
            max_records: 1,
        });
        assert_eq!(
            client
                .submit_tile_pooled(&display, &query)
                .unwrap_err()
                .kind,
            ErrorKind::Busy
        );
        let error = terminal_error(
            ViewError::new(ErrorKind::Unavailable, "status"),
            &client.shared,
            client.connection,
        );
        tx.send(ClientEvent::Response {
            request: first,
            reply: Err(error),
        })
        .unwrap();
        drop(client.poll());
        assert_eq!(
            client
                .submit_tile_pooled(&display, &query)
                .unwrap_err()
                .kind,
            ErrorKind::Busy
        );
        client.finish_tile_pooled(first).unwrap();
        assert!(client.submit_tile_pooled(&display, &query).is_ok());
    }

    #[test]
    fn foreground_observation_scratch_is_prepaid_through_consumption() {
        let (mut client, tx) = fixture(Limits {
            json_bytes: 1024,
            frame_bytes: 65536,
            tile_label_bytes: 1,
            ..Limits::default()
        });
        client.configure_tile_pool(100_000, 100_000).unwrap();
        let request = Request::ObservationsQuery(crate::observation::ObservationsQuery {
            session: key().session,
            after: 0,
            limit: 1,
        });
        let id = client.submit_foreground(None, &request, 5_000).unwrap();
        assert_eq!(
            client
                .pending
                .get(&id)
                .unwrap()
                .foreground_scratch
                .as_ref()
                .unwrap()
                .bytes(),
            5_000
        );
        assert!(!client.foreground_scratch_covers(id, 1));
        let error = terminal_error(
            ViewError::new(ErrorKind::Unavailable, "observations"),
            &client.shared,
            client.connection,
        );
        tx.send(ClientEvent::Response {
            request: id,
            reply: Err(error),
        })
        .unwrap();
        drop(client.poll());
        assert!(client.foreground_scratch_covers(id, 5_000));
        assert!(!client.foreground_scratch_covers(id, 5_001));
        client.finish_tile_pooled(id).unwrap();
        assert!(!client.foreground_scratch_covers(id, 1));
    }
    #[test]
    fn pooled_tile_cancel_keeps_gate_until_physical_terminal() {
        use crate::request::{LayerKind, TileBounds, TileQuery};
        use sc_core::geom::{Point, Rect};
        let (mut client, tx) = fixture(Limits {
            json_bytes: 1024,
            frame_bytes: 65536,
            tile_label_bytes: 1,
            ..Limits::default()
        });
        let display = begin(&mut client, lease(key()));
        client.configure_tile_pool(100_000, 100_000).unwrap();
        let query = Request::TileQuery(TileQuery {
            lease: display.lease,
            key: display.key,
            rect: Rect::new(Point { x: 0, y: 0 }, Point { x: 10, y: 10 }),
            lod: 2,
            min_area: 0,
            bounds: TileBounds::Source,
            layers: vec![LayerKind::Instances],
            max_records: 1,
        });
        let first = client.submit_tile_pooled(&display, &query).unwrap();
        let command = client
            .shared
            .queue
            .lock()
            .unwrap()
            .commands
            .pop_front()
            .unwrap();
        assert!(command.response_budget.is_some());
        client.cancel(first);
        assert_eq!(
            client
                .submit_tile_pooled(&display, &query)
                .unwrap_err()
                .kind,
            ErrorKind::Busy
        );
        let error = terminal_error(
            ViewError::new(ErrorKind::Cancelled, "cancelled"),
            &client.shared,
            client.connection,
        );
        tx.send(ClientEvent::Response {
            request: first,
            reply: Err(error),
        })
        .unwrap();
        assert!(client.poll().is_empty());
        drop(command);
        assert!(client.submit_tile_pooled(&display, &query).is_ok());
    }

    #[test]
    fn pooled_tile_success_keeps_gate_until_explicit_settlement() {
        use crate::request::{LayerKind, TileBounds, TileQuery};
        use sc_core::geom::{Point, Rect};
        let (mut client, tx) = fixture(Limits {
            json_bytes: 1024,
            frame_bytes: 65536,
            tile_label_bytes: 1,
            ..Limits::default()
        });
        let display = begin(&mut client, lease(key()));
        client.configure_tile_pool(100_000, 100_000).unwrap();
        let query = Request::TileQuery(TileQuery {
            lease: display.lease,
            key: display.key,
            rect: Rect::new(Point { x: 0, y: 0 }, Point { x: 10, y: 10 }),
            lod: 2,
            min_area: 0,
            bounds: TileBounds::Source,
            layers: vec![LayerKind::Instances],
            max_records: 1,
        });
        let first = client.submit_tile_pooled(&display, &query).unwrap();
        let command = client
            .shared
            .queue
            .lock()
            .unwrap()
            .commands
            .pop_front()
            .unwrap();
        let metadata = ReplyHandle::new(
            QueryResult {
                key: key(),
                data: TileMetadata {
                    tile_id: 11,
                    unavailable_layers: vec![],
                    technology_layers: vec![],
                },
                truncated: false,
                next: None,
            },
            client.budget.reserve(4096).unwrap(),
            Stamp::default(),
        );
        let result = ViewReply::Tile(ReplyHandle::new(
            TileReply {
                metadata,
                tile: crate::tile::Tile {
                    key: key(),
                    tile_id: 11,
                    lod: 2,
                    records: vec![],
                    label_pool: vec![],
                },
            },
            client.budget.reserve(4096).unwrap(),
            Stamp {
                connection: display.connection,
                generation: display.generation,
                request: first.0,
            },
        ));
        tx.send(ClientEvent::Response {
            request: first,
            reply: Ok(result),
        })
        .unwrap();
        let events = client.poll();
        assert_eq!(events.len(), 1);
        assert!(client.cached(first).is_some());
        assert_eq!(
            client
                .submit_tile_pooled(&display, &query)
                .unwrap_err()
                .kind,
            ErrorKind::Busy
        );
        drop(events);
        client.finish_tile_pooled(first).unwrap();
        assert!(client.cached(first).is_none());
        drop(command);
        assert!(client.submit_tile_pooled(&display, &query).is_ok());
    }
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
            leases: Mutex::new(LeaseLedger::default()),
            signals: std::array::from_fn(|_| LeaseSignal::default()),
            internal_ordinary: AtomicU64::new(0),
            live_renewal: AtomicU64::new(0),
            lease_budget: Mutex::new(None),
            _bookkeeping: None,
            terminal,
            wake: None,
            worker_wake: None,
            #[cfg(test)]
            polling: AtomicBool::new(false),
            #[cfg(test)]
            polls: AtomicU64::new(0),
            #[cfg(feature = "review-metrics")]
            review: ReviewAtomic::default(),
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
                tile_pool: None,
                tile_completed: None,
                command_budget: None,
                connection: 88,
                generation: 0,
                display: None,
                lease_records: [None, None],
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
    fn begin(client: &mut Client, lease: Lease) -> DisplayRequest {
        // The fixture models confirmed previous release followed by an acquired response.
        fixture_install(client, 0, lease.clone());
        client.begin_view(lease)
    }
    #[test]
    fn acquisition_reserves_a_physical_record_even_when_cancelled() {
        let (mut client, _) = fixture(Limits {
            lease_per_client: 2,
            ..Limits::default()
        });
        client.shared.leases.lock().unwrap().records = [None, None];
        let acquire = Request::AcquireLatest(crate::request::AcquireLatest {});
        let first = client.submit(&acquire).unwrap();
        client.cancel(first);
        let error = client.submit(&acquire).unwrap_err();
        assert_eq!(error.kind, ErrorKind::Busy);
        assert_eq!(error.message, "view acquisition is already pending");
        assert_eq!(client.shared.queue.lock().unwrap().commands.len(), 1);
    }
    fn scoped_control_mismatch_is_pure(release: bool, wrong_key: bool) {
        let (mut client, _) = fixture(Limits {
            lease_per_client: 2,
            ..Limits::default()
        });
        let displayed_lease = lease(key());
        let displayed = begin(&mut client, displayed_lease.clone());
        let candidate_lease = Lease {
            lease: LeaseId(8),
            ..displayed_lease.clone()
        };
        fixture_install(&mut client, 1, candidate_lease.clone());
        let candidate = client.stage_view(candidate_lease.clone()).unwrap();
        assert_eq!(displayed.key, candidate.key);
        assert_ne!(displayed.lease, candidate.lease);
        let (target, request_key) = if wrong_key {
            (
                candidate.lease,
                ViewKey {
                    epoch: key().epoch + 1,
                    ..key()
                },
            )
        } else {
            (displayed.lease, displayed.key)
        };
        let request = if release {
            Request::ReleaseLease(crate::request::ReleaseLease {
                lease: target,
                key: request_key,
            })
        } else {
            Request::RenewLease(crate::request::RenewLease {
                lease: target,
                key: request_key,
            })
        };
        let operation_state = |client: &Client| {
            client
                .shared
                .leases
                .lock()
                .unwrap()
                .records
                .each_ref()
                .map(|record| {
                    record.as_ref().map(|record| {
                        (
                            record.identity(),
                            record.deadline,
                            record.next_renew,
                            record.next_release,
                            record.valid,
                            record.renewal_pending,
                            record.release_pending,
                        )
                    })
                })
        };
        let before = operation_state(&client);
        let bytes = client.retained_bytes();
        let error = client.submit_view(&candidate, &request).unwrap_err();
        assert_eq!(error.kind, ErrorKind::StaleView);
        assert_eq!(error.kind.code(), -32002);
        assert_eq!(error.message, "lease control does not match view token");
        assert_eq!(error.key, Some(request_key));
        assert_eq!(operation_state(&client), before);
        assert_eq!(client.retained_bytes(), bytes);
        assert!(client.pending.is_empty());
        let queue = client.shared.queue.lock().unwrap();
        assert!(queue.commands.is_empty());
        assert_eq!(queue.next, 2);
        drop(queue);
        assert_eq!(client.shared.live_renewal.load(Ordering::Acquire), 0);
        assert_eq!(client.shared.internal_ordinary.load(Ordering::Acquire), 0);
        assert_eq!(client.shared.signals[0].retire.load(Ordering::Acquire), 0);
        assert_eq!(client.shared.signals[1].retire.load(Ordering::Acquire), 0);
        assert_eq!(client.display, Some(displayed));
        assert!(client.view_is_valid(&displayed));
        assert!(client.view_is_valid(&candidate));
    }
    #[test]
    fn scoped_control_renew_rejects_other_same_key_lease_before_admission() {
        scoped_control_mismatch_is_pure(false, false);
    }
    #[test]
    fn scoped_control_release_rejects_other_same_key_lease_before_admission() {
        scoped_control_mismatch_is_pure(true, false);
    }
    #[test]
    fn scoped_control_renew_rejects_wrong_key_before_admission() {
        scoped_control_mismatch_is_pure(false, true);
    }
    #[test]
    fn scoped_control_release_rejects_wrong_key_before_admission() {
        scoped_control_mismatch_is_pure(true, true);
    }
    #[test]
    fn matching_scoped_and_legacy_controls_keep_exact_owned_targeting() {
        for release in [false, true] {
            for scoped in [false, true] {
                let (mut client, _) = fixture(Limits {
                    lease_per_client: 2,
                    ..Limits::default()
                });
                let displayed_lease = lease(key());
                let displayed = begin(&mut client, displayed_lease.clone());
                let candidate_lease = Lease {
                    lease: LeaseId(8),
                    ..displayed_lease
                };
                fixture_install(&mut client, 1, candidate_lease.clone());
                let candidate = client.stage_view(candidate_lease).unwrap();
                let target = if scoped {
                    candidate.lease
                } else {
                    displayed.lease
                };
                let request = if release {
                    Request::ReleaseLease(crate::request::ReleaseLease {
                        lease: target,
                        key: key(),
                    })
                } else {
                    Request::RenewLease(crate::request::RenewLease {
                        lease: target,
                        key: key(),
                    })
                };
                let id = if scoped {
                    client.submit_view(&candidate, &request)
                } else {
                    client.submit(&request)
                }
                .unwrap();
                assert!(
                    matches!(client.pending[&id].scope, RequestScope::Lease(identity) if identity.lease == target && identity.key == key())
                );
                let queue = client.shared.queue.lock().unwrap();
                assert_eq!(queue.commands.len(), 1);
                let command = queue.commands.front().unwrap();
                assert_eq!(command.id, id);
                assert!(
                    matches!(command.scope, RequestScope::Lease(identity) if identity.lease == target && identity.key == key())
                );
                let ledger = client.shared.leases.lock().unwrap();
                for record in ledger.records.iter().flatten() {
                    let targeted = record.lease.as_ref().unwrap().lease == target;
                    assert_eq!(record.release_pending, targeted && release);
                    assert_eq!(record.renewal_pending, targeted && !release);
                }
                assert!(client.view_is_valid(&displayed));
                assert!(client.view_is_valid(&candidate));
            }
        }
    }
    #[test]
    fn staging_keeps_display_and_other_acquired_owner_exact() {
        let (mut client, _) = fixture(Limits {
            lease_per_client: 2,
            ..Limits::default()
        });
        let a_lease = lease(key());
        let b_lease = Lease {
            lease: LeaseId(8),
            ..a_lease.clone()
        };
        fixture_install(&mut client, 0, a_lease.clone());
        fixture_install(&mut client, 1, b_lease.clone());
        let a = client.begin_view(a_lease);
        assert!(client.view_is_valid(&a));
        let b = client.stage_view(b_lease).unwrap();
        assert!(client.view_is_valid(&a));
        assert!(client.view_is_valid(&b));
        let old = client.submit(&properties(key())).unwrap();
        let mut query = properties(key());
        let Request::PropertiesQuery(ref mut query_body) = query else {
            unreachable!()
        };
        query_body.lease = b.lease;
        assert_eq!(
            client.submit(&query).unwrap_err().kind,
            ErrorKind::StaleView
        );
        let candidate = client.submit_view(&b, &query).unwrap();
        assert!(!client.pending[&old].cancelled.load(Ordering::Acquire));
        assert!(!client.pending[&candidate].cancelled.load(Ordering::Acquire));
        let wrong = DisplayRequest {
            lease: LeaseId(99),
            ..b
        };
        assert!(!client.view_is_valid(&wrong));
        client.promote_view(&b).unwrap();
        assert!(!client.view_is_valid(&a));
        assert!(client.view_is_valid(&b));
        assert_eq!(client.display, Some(b));
        assert!(client.pending[&old].cancelled.load(Ordering::Acquire));
        assert!(!client.pending[&candidate].cancelled.load(Ordering::Acquire));
        let error = client
            .submit(&Request::AcquireLatest(AcquireLatest {}))
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::ResourceExhausted);
        assert_eq!(error.message, "client lease limit reached");
    }
    #[test]
    fn legacy_open_and_role_changes_do_not_wait_for_busy_worker_state() {
        let (mut client, _) = fixture(Limits {
            lease_per_client: 2,
            ..Limits::default()
        });
        let a_lease = lease(key());
        let b_lease = Lease {
            lease: LeaseId(8),
            ..a_lease.clone()
        };
        fixture_install(&mut client, 0, a_lease.clone());
        fixture_install(&mut client, 1, b_lease.clone());
        let shared = client.shared.clone();
        let ledger = shared.leases.lock().unwrap();
        let queue = shared.queue.lock().unwrap();
        let start = Instant::now();
        let a = client.begin_view(a_lease);
        let b = client.stage_view(b_lease).unwrap();
        client.abandon_view(&b).unwrap();
        assert!(start.elapsed() < Duration::from_millis(50));
        assert!(client.view_is_valid(&a));
        assert!(!client.view_is_valid(&b));
        assert!(!shared.stop.load(Ordering::Acquire));
        assert_eq!(
            shared.signals[1].retire.load(Ordering::Acquire),
            ledger.records[1].as_ref().unwrap().acquisition
        );
        assert_eq!(shared.signals[0].retire.load(Ordering::Acquire), 0);
        assert!(queue.commands.is_empty());
        drop(queue);
        drop(ledger);
    }
    #[test]
    fn legacy_rebegin_owned_lease_keeps_transport_and_admission_deadline() {
        let (mut client, _) = fixture(Limits::default());
        let lease = lease(key());
        let a = begin(&mut client, lease.clone());
        let deadline = fixture_deadline(&client);
        let query = client.submit(&properties(key())).unwrap();
        let command = client
            .submit(&Request::CommandRequest(crate::request::CommandRequest {
                expected: key(),
                registry_id: "db.stats".into(),
                params: serde_json::json!({}),
                knob_overrides: BTreeMap::new(),
            }))
            .unwrap();
        let again = client.begin_view(lease);
        assert_ne!(again.generation, a.generation);
        assert!(client.view_is_valid(&again));
        assert_eq!(fixture_deadline(&client), deadline);
        assert!(client.pending[&query].cancelled.load(Ordering::Acquire));
        assert!(!client.pending[&command].cancelled.load(Ordering::Acquire));
        assert!(!client.closed);
        assert!(!client.shared.stop.load(Ordering::Acquire));
    }
    #[test]
    fn confirmed_disposal_clears_only_the_obsolete_candidate_mirror() {
        let (mut client, _) = fixture(Limits {
            lease_per_client: 2,
            ..Limits::default()
        });
        let first = lease(key());
        let second = Lease {
            lease: LeaseId(8),
            ..first.clone()
        };
        fixture_install(&mut client, 0, first.clone());
        fixture_install(&mut client, 1, second.clone());
        let a = client.stage_view(first).unwrap();
        client.shared.leases.lock().unwrap().records[0] = None;
        client.shared.signals[0]
            .incarnation
            .store(0, Ordering::Release);
        client.poll();
        assert!(!client.view_is_valid(&a));
        let b = client.stage_view(second).unwrap();
        assert_eq!(b.lease, LeaseId(8));
        assert!(client.view_is_valid(&b));
    }
    #[test]
    fn reused_slot_rejects_old_incarnation_deadline_and_role_intent() {
        let (mut client, _) = fixture(Limits::default());
        let a = begin(&mut client, lease(key()));
        let old = client.lease_records[0].as_ref().unwrap().acquisition;
        let later = Lease {
            lease: LeaseId(9),
            ..lease(key())
        };
        fixture_install(&mut client, 0, later.clone());
        let current = client.begin_view(later);
        client.shared.signals[0]
            .retire
            .store(old, Ordering::Release);
        assert_eq!(current.key, a.key);
        assert_ne!(current.generation, a.generation);
        assert_ne!(current.lease, a.lease);
        assert!(!client.view_is_valid(&a));
        assert!(client.view_is_valid(&current));
        assert_ne!(
            client.shared.signals[0].retire.load(Ordering::Acquire),
            client.shared.leases.lock().unwrap().records[0]
                .as_ref()
                .unwrap()
                .acquisition
        );
    }
    #[test]
    fn exact_lease_cannot_have_two_pending_renewals() {
        let (mut client, _) = fixture(Limits::default());
        begin(&mut client, lease(key()));
        let renew = Request::RenewLease(crate::request::RenewLease {
            lease: LeaseId(7),
            key: key(),
        });
        client.submit(&renew).unwrap();
        let error = client.submit(&renew).unwrap_err();
        assert_eq!(error.kind, ErrorKind::Busy);
        assert_eq!(error.message, "lease renewal is already pending");
        assert_eq!(client.shared.queue.lock().unwrap().commands.len(), 1);
    }
    #[test]
    fn lease_negotiation_never_raises_policy_or_adds_a_third_record() {
        for (server, caller) in [(2, 1), (1, 2), (3, 3)] {
            let mut limits = Limits {
                lease_per_client: caller,
                ..Limits::default()
            };
            limits
                .negotiate(&Limits {
                    lease_per_client: server,
                    ..Limits::default()
                })
                .unwrap();
            assert_eq!(limits.lease_per_client, caller.min(server));
            let (mut client, _) = fixture(limits);
            let a = lease(key());
            fixture_install(&mut client, 0, a.clone());
            if caller.min(server) > 1 {
                fixture_install(
                    &mut client,
                    1,
                    Lease {
                        lease: LeaseId(8),
                        ..a
                    },
                );
            }
            let error = client
                .submit(&Request::AcquireLatest(AcquireLatest {}))
                .unwrap_err();
            assert_eq!(error.kind, ErrorKind::ResourceExhausted);
            assert_eq!(error.message, "client lease limit reached");
            assert!(client.shared.queue.lock().unwrap().commands.is_empty());
        }
    }
    #[test]
    fn scoped_record_requested_layouts_are_fixed_and_admitted_before_connect() {
        let mut limits = Limits {
            lease_per_client: 2,
            ..Limits::default()
        };
        limits.cache_bytes =
            bookkeeping_bytes(&limits).unwrap() + limits.string_bytes * 4 + 8192 - 1;
        let result = Client::connect_local(
            LocalTarget {
                executable: "/missing/sc".into(),
                run: "/missing/run".into(),
            },
            limits,
        );
        let error = match result {
            Err(error) => error,
            Ok(client) => {
                drop(client);
                panic!("underfunded fixed storage reached worker startup")
            }
        };
        assert_eq!(error.kind, ErrorKind::ResourceExhausted);
        assert_eq!(error.message, "client cache_bytes exhausted");
        eprintln!(
            "requested layouts: worker_record={} caller_mirror={} signal={} ledger={} shared={} client={} command={} pending={} flight={}",
            std::mem::size_of::<LeaseRecord>(),
            std::mem::size_of::<CallerLease>(),
            std::mem::size_of::<LeaseSignal>(),
            std::mem::size_of::<LeaseLedger>(),
            std::mem::size_of::<Shared>(),
            std::mem::size_of::<Client>(),
            std::mem::size_of::<Command>(),
            std::mem::size_of::<Pending>(),
            worker::flight_bytes()
        );
    }
    #[test]
    fn descriptor_identity_is_admitted_alongside_wire_and_decoder_handoff() {
        let (mut client, _) = fixture(Limits {
            lease_per_client: 2,
            ..Limits::default()
        });
        let displayed = begin(&mut client, lease(key()));
        let candidate_lease = Lease {
            lease: LeaseId(8),
            ..lease(key())
        };
        fixture_install(&mut client, 1, candidate_lease.clone());
        let candidate = client.stage_view(candidate_lease).unwrap();
        let request = Request::RegistryDescribe(crate::request::RegistryDescribe {
            session: key().session,
            registry_id: "io.write_def".into(),
        });
        let count = request_bytes(&request, client.limits.json_bytes).unwrap();
        let before = client.budget.used();
        let id = client.submit(&request).unwrap();
        client.abandon_view(&candidate).unwrap();
        assert!(client.view_is_valid(&displayed));
        assert!(!client.view_is_valid(&candidate));
        assert!(!client.pending[&id].cancelled.load(Ordering::Acquire));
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
    #[allow(
        clippy::too_many_lines,
        reason = "one display transition compares the independent request families on the same client"
    )]
    fn observation_session_scope_preserves_other_families_on_display_change() {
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
            Request::ObservationsQuery(crate::observation::ObservationsQuery {
                session: key().session,
                after: 0,
                limit: 1,
            }),
        ];
        let ids: Vec<_> = requests
            .iter()
            .map(|request| client.submit(request).unwrap())
            .collect();
        begin(&mut client, lease(key()));
        let query = client.submit(&properties(key())).unwrap();
        client.shared.leases.lock().unwrap().records = [
            Some(fixture_record(lease(ViewKey {
                epoch: key().epoch + 1,
                ..key()
            }))),
            None,
        ];
        begin(
            &mut client,
            lease(ViewKey {
                epoch: key().epoch + 1,
                ..key()
            }),
        );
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
                let bytes = serde_json::to_vec(&serde_json::json!({"key":key(),"command_state":{"view":key(),"revision":0},"outcome":"accepted","recovery":"not_needed","readiness":"ready","publication":"queued","report":{"availability":"available","data":{"output":{"modules":1},"diagnostics":[],"metrics":[]}}})).unwrap();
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
            } else if index == 5 {
                let bytes=serde_json::to_vec(&serde_json::json!({"session":key().session,"after":0,"through":0,"first_sequence":1,"last_sequence":0,"dropped_before":0,"stream_state":"live",
                    "current":{"attempt":null,"step":null,"step_truncated":false,"state":"idle","progress":{"done":0,"total":0},"key":key(),"readiness":"ready","publication":"queued"},"records":[],"more":false})).unwrap();
                let len = bytes.len();
                ViewReply::Observations(ReplyHandle::new(
                    crate::observation::RawObservationPage::from_frame(
                        bytes,
                        0..len,
                        crate::observation::ObservationsQuery {
                            session: key().session,
                            after: 0,
                            limit: 1,
                        },
                        &client.limits,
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
                    geometry: crate::response::ObjectGeometry::Available {
                        bounds: [-50, 20, 90, 70],
                    },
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
    fn history_failures_require_exact_display_and_request_authority() {
        let (mut client, _) = fixture(Limits::default());
        let display = begin(&mut client, lease(key()));
        let id = client
            .submit(&Request::HistoryQuery(crate::request::HistoryQuery {
                lease: display.lease,
                key: display.key,
                limit: 1,
                cursor: None,
            }))
            .unwrap();
        let stamp = Stamp {
            connection: client.connection,
            generation: display.generation,
            request: id.0,
        };
        let error = |stamp, key| {
            ReplyHandle::new(
                ViewError::new(ErrorKind::Unavailable, "history metadata was not captured")
                    .with_key(key),
                client.budget.reserve(4096).unwrap(),
                stamp,
            )
        };
        let accepted = error(stamp, display.key);
        assert!(client.accept_error(&display, id, &accepted));
        for changed in [
            Stamp {
                connection: stamp.connection + 1,
                ..stamp
            },
            Stamp {
                generation: stamp.generation + 1,
                ..stamp
            },
            Stamp {
                request: stamp.request + 1,
                ..stamp
            },
        ] {
            assert!(!client.accept_error(&display, id, &error(changed, display.key)));
        }
        assert!(!client.accept_error(&display, RequestId(id.0 + 1), &accepted));
        assert!(!client.accept_error(
            &display,
            id,
            &error(
                stamp,
                ViewKey {
                    revision: 99,
                    ..display.key
                }
            )
        ));
        let (mut second, _) = fixture(Limits::default());
        second.connection = next_connection(&CONNECTIONS).unwrap();
        let second_display = begin(&mut second, lease(key()));
        assert_ne!(second_display.connection, display.connection);
        assert_eq!(second_display.key, display.key);
        let reused = second
            .submit(&Request::HistoryQuery(crate::request::HistoryQuery {
                lease: second_display.lease,
                key: second_display.key,
                limit: 1,
                cursor: None,
            }))
            .unwrap();
        assert_eq!(reused, id);
        assert!(!second.accept_error(&second_display, reused, &accepted));
        client.cancel(id);
        assert!(!client.accept_error(&display, id, &accepted));
        let replacement = Lease {
            lease: crate::LeaseId(2),
            ..lease(key())
        };
        fixture_install(&mut client, 0, replacement.clone());
        let replacement = begin(&mut client, replacement);
        assert_eq!(replacement.key, display.key);
        assert_ne!(replacement.lease, display.lease);
        assert!(!client.accept_error(&replacement, id, &accepted));
    }
    #[test]
    fn delayed_a_b_a_never_revalidates_first_a() {
        let (mut client, _) = fixture(Limits::default());
        let a = begin(&mut client, lease(key()));
        let id = client.submit(&properties(key())).unwrap();
        let old = reply(&client, id);
        assert!(client.accept(&a, id, &old));
        let mut b = key();
        b.epoch += 1;
        client.shared.leases.lock().unwrap().records = [Some(fixture_record(lease(b))), None];
        begin(&mut client, lease(b));
        fixture_install(&mut client, 0, lease(key()));
        let final_a = begin(&mut client, lease(key()));
        assert_eq!(final_a.key, a.key);
        assert_ne!(final_a.generation, a.generation);
        assert!(!client.accept(&final_a, id, &old));
        assert!(!client.accept(&a, id, &old));
        assert!(client.cached(id).is_none());
    }
    #[test]
    fn cancelled_queued_completion_is_suppressed_before_poll() {
        let (mut client, tx) = fixture(Limits::default());
        let display = begin(&mut client, lease(key()));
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
        let _ = begin(&mut first, lease(key()));
        let id = first.submit(&properties(key())).unwrap();
        let value = reply(&first, id);
        let (mut second, _) = fixture(Limits::default());
        second.connection += 1;
        let display = begin(&mut second, lease(key()));
        let reused = second.submit(&properties(key())).unwrap();
        assert_eq!(id, reused);
        assert!(!second.accept(&display, reused, &value));
    }
    #[test]
    fn expired_display_is_unavailable_and_never_rebound() {
        let (mut client, _) = fixture(Limits::default());
        let display = begin(&mut client, lease(key()));
        let id = client.submit(&properties(key())).unwrap();
        let value = reply(&client, id);
        let deadline = Instant::now()
            .checked_sub(Duration::from_millis(1))
            .unwrap();
        let mut ledger = client.shared.leases.lock().unwrap();
        ledger.records[0].as_mut().unwrap().deadline = deadline;
        client.shared.signals[0]
            .publish(ledger.records[0].as_ref().unwrap(), client.shared.started);
        drop(ledger);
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
        begin(&mut client, lease(key()));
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
        let display = begin(&mut client, lease(key()));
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
        let display = begin(&mut client, lease(key()));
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
        begin(&mut client, lease(key()));
        let request = Request::TileQuery(TileQuery {
            bounds: crate::request::TileBounds::Clipped,
            lease: LeaseId(7),
            key: key(),
            rect: Rect::new(Point { x: -1, y: -1 }, Point { x: 1, y: 1 }),
            lod: 2,
            min_area: 0,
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
        begin(&mut client, lease(key()));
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
        begin(&mut client, lease(key()));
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
        fixture_install(&mut client, 0, lease(key()));
        let mut ledger = client.shared.leases.lock().unwrap();
        ledger.records[0].as_mut().unwrap().deadline = Instant::now()
            .checked_sub(Duration::from_millis(90))
            .unwrap();
        client.shared.signals[0]
            .publish(ledger.records[0].as_ref().unwrap(), client.shared.started);
        drop(ledger);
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
    #[test]
    fn prepared_command_preserves_previous_terminal_through_next_submission() {
        let (mut client, mut peer, done) = start(Limits::default());
        peer.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        handshake(&mut client, &mut peer);
        let lease = acquired(
            &mut client,
            &mut peer,
            Lease {
                lease: LeaseId(7),
                key: key(),
                idle_ms: 60_000,
            },
        );
        client.begin_view(lease);
        client
            .configure_protected_lanes(20_000_000, 17_000_000)
            .unwrap();
        let payload = crate::request::CommandRequest {
            expected: key(),
            registry_id: "db.stats".into(),
            params: serde_json::json!({}),
            knob_overrides: BTreeMap::new(),
        };
        let send = |client: &mut Client| {
            let completion = client.reserve_command_buffer(1024 * 1024).unwrap();
            let prepared = client
                .command_preparation(key(), completion)
                .unwrap()
                .encode(&payload)
                .unwrap();
            client.submit_prepared_command(prepared).unwrap()
        };
        let first = send(&mut client);
        assert_eq!(receive(&mut peer).0, first.0);
        let result = serde_json::json!({"key":key(),"command_state":{"view":key(),"revision":0},"outcome":"accepted","recovery":"not_needed","readiness":"ready","publication":"queued","report":{"availability":"available","data":{"output":{"modules":1},"diagnostics":[],"metrics":[]}}});
        respond(&mut peer, first.0, &result);
        let previous = completed(&mut client, first);
        assert!(matches!(previous, ViewReply::Command(_)));
        let replacement = client.reserve_command_buffer(1024 * 1024).unwrap();
        let second = send(&mut client);
        assert_eq!(receive(&mut peer).0, second.0);
        assert!(matches!(previous, ViewReply::Command(_)));
        respond(&mut peer, second.0, &result);
        assert!(matches!(
            completed(&mut client, second),
            ViewReply::Command(_)
        ));
        drop(replacement);
        drop(previous);
        drop(client);
        assert!(done.recv_timeout(Duration::from_secs(3)).unwrap().is_ok());
    }
    #[test]
    fn protected_lease_lane_renews_when_root_credit_is_full() {
        let (mut client, mut peer, done) = start(Limits::default());
        peer.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        handshake(&mut client, &mut peer);
        let lease = acquired(
            &mut client,
            &mut peer,
            Lease {
                lease: LeaseId(7),
                key: key(),
                idle_ms: 60_000,
            },
        );
        client.begin_view(lease);
        client
            .configure_protected_lanes(20_000_000, 17_000_000)
            .unwrap();
        let remaining = client.limits.cache_bytes - client.retained_bytes();
        let held = client.budget.reserve(remaining).unwrap();
        client.shared.leases.lock().unwrap().records[0]
            .as_mut()
            .unwrap()
            .next_renew = Instant::now();
        let (id, request) = receive(&mut peer);
        assert_eq!(request["method"], "renew_lease");
        respond(&mut peer, id, &());
        drop(held);
        drop(client);
        assert!(done.recv_timeout(Duration::from_secs(3)).unwrap().is_ok());
    }

    #[test]
    fn protected_command_terminal_arrives_when_root_credit_is_full() {
        let (mut client, mut peer, done) = start(Limits::default());
        peer.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        handshake(&mut client, &mut peer);
        let lease = acquired(
            &mut client,
            &mut peer,
            Lease {
                lease: LeaseId(7),
                key: key(),
                idle_ms: 60_000,
            },
        );
        client.begin_view(lease);
        client
            .configure_protected_lanes(20_000_000, 17_000_000)
            .unwrap();
        let command = submit_ready(
            &mut client,
            &Request::CommandRequest(crate::request::CommandRequest {
                expected: key(),
                registry_id: "db.stats".into(),
                params: serde_json::json!({}),
                knob_overrides: BTreeMap::new(),
            }),
        );
        assert_eq!(receive(&mut peer).0, command.0);
        let remaining = client.limits.cache_bytes - client.retained_bytes();
        let held = client.budget.reserve(remaining).unwrap();
        respond(
            &mut peer,
            command.0,
            &serde_json::json!({"key":key(),"command_state":{"view":key(),"revision":0},"outcome":"accepted","recovery":"not_needed","readiness":"ready","publication":"queued","report":{"availability":"available","data":{"output":{"modules":1},"diagnostics":[],"metrics":[]}}}),
        );
        let result = completed(&mut client, command);
        assert!(matches!(result, ViewReply::Command(_)));
        drop(held);
        drop(client);
        assert!(done.recv_timeout(Duration::from_secs(3)).unwrap().is_ok());
    }
    #[test]
    fn protected_caller_release_completes_when_root_credit_is_full() {
        let (mut client, mut peer, done) = start(Limits::default());
        peer.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        handshake(&mut client, &mut peer);
        let lease = acquired(
            &mut client,
            &mut peer,
            Lease {
                lease: LeaseId(7),
                key: key(),
                idle_ms: 60_000,
            },
        );
        client.begin_view(lease.clone());
        client
            .configure_protected_lanes(20_000_000, 17_000_000)
            .unwrap();
        let remaining = client.limits.cache_bytes - client.retained_bytes();
        let held = client.budget.reserve(remaining).unwrap();
        // Busy only means the worker holds lease or command admission for a moment.
        let release = submit_ready(
            &mut client,
            &Request::ReleaseLease(crate::request::ReleaseLease {
                lease: lease.lease,
                key: lease.key,
            }),
        );
        let (id, request) = receive(&mut peer);
        assert_eq!(id, release.0);
        assert_eq!(request["method"], "release_lease");
        respond(&mut peer, id, &());
        assert!(matches!(
            completed(&mut client, release),
            ViewReply::Unit(_)
        ));
        drop(held);
        drop(client);
        assert!(done.recv_timeout(Duration::from_secs(3)).unwrap().is_ok());
    }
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
            leases: Mutex::new(LeaseLedger::default()),
            signals: std::array::from_fn(|_| LeaseSignal::default()),
            internal_ordinary: AtomicU64::new(0),
            live_renewal: AtomicU64::new(0),
            lease_budget: Mutex::new(None),
            _bookkeeping: None,
            terminal,
            wake: None,
            worker_wake: Some(WorkerWake::new().unwrap()),
            #[cfg(test)]
            polling: AtomicBool::new(false),
            #[cfg(test)]
            polls: AtomicU64::new(0),
            #[cfg(feature = "review-metrics")]
            review: ReviewAtomic::default(),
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
                tile_pool: None,
                tile_completed: None,
                command_budget: None,
                connection: 99,
                generation: 0,
                display: None,
                lease_records: [None, None],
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
    #[test]
    fn queued_request_wakes_worker_during_long_poll() {
        let limits = Limits {
            // Without the wake the worker sleeps far longer than the guard below.
            refresh_ms: 600_000,
            query_soft_deadline_ms: 600_000,
            ..Limits::default()
        };
        let (mut client, mut peer, done) = start(limits);
        handshake(&mut client, &mut peer);
        let until = Instant::now() + Duration::from_secs(2);
        while !client.shared.polling.load(Ordering::Acquire) {
            assert!(Instant::now() < until, "worker never entered its idle poll");
            std::thread::yield_now();
        }
        let id = submit_ready(
            &mut client,
            &Request::SessionStatus(crate::request::SessionStatus {}),
        );
        let mut pollfds = [rustix::event::PollFd::new(
            &peer,
            rustix::event::PollFlags::IN,
        )];
        let timeout = rustix::event::Timespec::try_from(Duration::from_secs(60)).unwrap();
        rustix::event::poll(&mut pollfds, Some(&timeout)).unwrap();
        assert!(
            pollfds[0].revents().contains(rustix::event::PollFlags::IN),
            "queued request was not delivered before the idle poll timed out"
        );
        let (received, request) = receive(&mut peer);
        assert_eq!(received, id.0);
        assert_eq!(request["method"], "session_status");
        drop(client);
        assert!(done.recv_timeout(Duration::from_secs(3)).unwrap().is_ok());
    }
    #[cfg(feature = "review-metrics")]
    #[test]
    fn review_stream_bytes_count_actual_partial_proxy_io() {
        let (mut client, mut peer, done) = start(Limits::default());
        let mut header = [0_u8; 24];
        peer.read_exact(&mut header).unwrap();
        let parsed = crate::frame::FrameHeader::decode(&header, &Limits::default()).unwrap();
        let mut request = vec![0; parsed.payload_bytes];
        peer.read_exact(&mut request).unwrap();
        let hello = HelloResponse {
            version: crate::request::Version::CURRENT,
            status: crate::response::SessionStatus::query_only(key().session, Some(key())),
            limits: client.limits.clone(),
            timing: crate::timing::TimingCapability {
                configuration: None,
                positive_analysis: false,
            },
        };
        let payload =
            serde_json::to_vec(&serde_json::json!({"jsonrpc":"2.0","id":"1","result":hello}))
                .unwrap();
        let frame = encode_frame(
            &Frame {
                kind: FrameKind::Json,
                request_id: 1,
                payload,
            },
            &Limits::default(),
        )
        .unwrap();
        for chunk in frame.chunks(3) {
            peer.write_all(chunk).unwrap();
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        while !client.ready {
            client.poll();
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        let stats = client.review_counters().unwrap();
        assert_eq!(
            stats.stream_written_bytes,
            u64::try_from(24 + request.len()).unwrap()
        );
        assert_eq!(stats.stream_read_bytes, u64::try_from(frame.len()).unwrap());
        assert_eq!(stats.tile_requests, 0);
        assert_eq!(stats.decoded_tiles, 0);
        drop(client);
        assert!(done.recv_timeout(Duration::from_secs(3)).unwrap().is_ok());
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
    fn acquired(client: &mut Client, peer: &mut UnixStream, lease: Lease) -> Lease {
        let id = submit_ready(client, &Request::AcquireLatest(AcquireLatest {}));
        let (wire_id, request) = receive(peer);
        assert_eq!(wire_id, id.0);
        assert_eq!(request["method"], "acquire_latest");
        respond(peer, id.0, &lease);
        let ViewReply::Lease(reply) = completed(client, id) else {
            panic!("missing acquired lease")
        };
        assert_eq!(*reply, lease);
        lease
    }
    fn submit_ready(client: &mut Client, request: &Request) -> RequestId {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match client.submit(request) {
                Ok(id) => return id,
                Err(error) if error.kind == ErrorKind::Busy => {
                    assert!(
                        Instant::now() < deadline,
                        "fixed admission stayed busy: {error:?}"
                    );
                    std::thread::yield_now();
                }
                Err(error) => panic!("unexpected admission failure: {error:?}"),
            }
        }
    }
    /// The refusal of a request, after any Busy answer of the moment.
    fn refused(client: &mut Client, request: &Request) -> ViewError {
        let guard = Instant::now() + Duration::from_secs(60);
        loop {
            match client.submit(request) {
                Err(error) if error.kind == ErrorKind::Busy => {
                    assert!(Instant::now() < guard, "admission stayed busy: {error:?}");
                    std::thread::yield_now();
                }
                Err(error) => return error,
                Ok(id) => panic!("request {id:?} was admitted"),
            }
        }
    }
    /// Wait until the worker entered its idle poll `passes` more times. The
    /// second one ends a pass that started after the caller's last change; the
    /// third starts after that pass wrote its requests.
    fn wait_worker_passes(client: &Client, passes: u64) {
        let target = client.shared.polls.load(Ordering::Acquire) + passes;
        let guard = Instant::now() + Duration::from_secs(60);
        while client.shared.polls.load(Ordering::Acquire) < target {
            assert!(Instant::now() < guard, "worker stopped polling");
            std::thread::yield_now();
        }
    }
    fn properties_for(lease: &Lease) -> Request {
        Request::PropertiesQuery(PropertiesQuery {
            lease: lease.lease,
            key: lease.key,
            object: ObjectId {
                kind: ObjectKind::Instance,
                raw: 0,
            },
            limit: 8,
            cursor: None,
        })
    }
    fn respond_error(peer: &mut UnixStream, id: u64, error: &ViewError) {
        let payload = serde_json::to_vec(&serde_json::json!({"jsonrpc":"2.0","id":id.to_string(),"error":{"code":error.kind.code(),"message":error.message,"data":error}})).unwrap();
        peer.write_all(
            &encode_frame(
                &Frame {
                    kind: FrameKind::Json,
                    request_id: id,
                    payload,
                },
                &Limits::default(),
            )
            .unwrap(),
        )
        .unwrap();
    }
    #[test]
    fn transient_release_refusal_preserves_display_and_respects_retry_delay() {
        let (mut client, mut peer, done) = start(Limits {
            lease_per_client: 2,
            refresh_ms: 1,
            lease_idle_ms: 600_000,
            lease_renew_ms: 300_000,
            ..Limits::default()
        });
        handshake(&mut client, &mut peer);
        let a_lease = acquired(
            &mut client,
            &mut peer,
            Lease {
                lease: LeaseId(7),
                key: key(),
                idle_ms: 600_000,
            },
        );
        let a = client.begin_view(a_lease.clone());
        let b_lease = acquired(
            &mut client,
            &mut peer,
            Lease {
                lease: LeaseId(8),
                ..a_lease
            },
        );
        let b = client.stage_view(b_lease).unwrap();
        client.abandon_view(&b).unwrap();
        let (release, wire) = receive(&mut peer);
        assert_eq!(wire["method"], "release_lease");
        assert_eq!(wire["params"]["lease"], 8);
        let mut error = ViewError::new(ErrorKind::Busy, "release temporarily busy").with_key(key());
        error.retry = Some(crate::error::Retry {
            retryable: true,
            after_ms: Some(600_000),
        });
        respond_error(&mut peer, release, &error);
        // A retry that ignored its delay would be on the socket after these passes.
        wait_worker_passes(&client, 3);
        peer.set_nonblocking(true).unwrap();
        let mut byte = [0];
        assert!(
            matches!(peer.read(&mut byte), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock),
            "release ignored its retry delay"
        );
        peer.set_nonblocking(false).unwrap();
        assert!(client.view_is_valid(&a));
        assert!(!client.view_is_valid(&b));
        client.shared.leases.lock().unwrap().records[1]
            .as_mut()
            .unwrap()
            .next_release = Instant::now();
        peer.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let (retry, wire) = receive(&mut peer);
        assert_eq!(wire["method"], "release_lease");
        assert_eq!(wire["params"]["lease"], 8);
        assert_ne!(retry, release);
        respond(&mut peer, retry, &());
        drop(client);
        assert!(done.recv_timeout(Duration::from_secs(2)).unwrap().is_ok());
    }
    #[test]
    fn caller_renewal_timeout_delivers_terminal_and_refunds_ordinary_admission() {
        let (mut client, mut peer, done) = start(Limits {
            lease_per_client: 2,
            requests_per_client: 2,
            refresh_ms: 1,
            query_soft_deadline_ms: 40,
            lease_idle_ms: 600_000,
            lease_renew_ms: 300_000,
            ..Limits::default()
        });
        handshake(&mut client, &mut peer);
        let lease = acquired(
            &mut client,
            &mut peer,
            Lease {
                lease: LeaseId(7),
                key: key(),
                idle_ms: 600_000,
            },
        );
        let view = client.begin_view(lease);
        let renew = submit_ready(
            &mut client,
            &Request::RenewLease(crate::request::RenewLease {
                lease: view.lease,
                key: view.key,
            }),
        );
        assert_eq!(receive(&mut peer).0, renew.0);
        let (release, wire) = receive(&mut peer);
        assert_eq!(wire["method"], "release_lease");
        assert_eq!(wire["params"]["lease"], 7);
        assert!(!client.view_is_valid(&view));
        assert!(client.pending.contains_key(&renew));
        respond(&mut peer, renew.0, &());
        let deadline = Instant::now() + Duration::from_secs(2);
        let error = loop {
            let mut found = None;
            for event in client.poll() {
                if let ClientEvent::Response { request, reply } = event {
                    assert_eq!(request, renew);
                    found = Some(reply.unwrap_err());
                } else {
                    panic!("lease timeout disconnected transport");
                }
            }
            if let Some(error) = found {
                break error;
            }
            assert!(
                Instant::now() < deadline,
                "caller renewal lost its terminal response"
            );
            std::thread::yield_now();
        };
        assert_eq!(error.kind, ErrorKind::Cancelled);
        assert_eq!(error.message, "local query deadline expired");
        assert_eq!(error.key, Some(view.key));
        assert!(!client.pending.contains_key(&renew));
        respond(&mut peer, release, &());
        let status = submit_ready(
            &mut client,
            &Request::SessionStatus(crate::request::SessionStatus {}),
        );
        assert_eq!(receive(&mut peer).0, status.0);
        respond(
            &mut peer,
            status.0,
            &crate::response::SessionStatus::query_only(key().session, Some(key())),
        );
        assert!(matches!(
            completed(&mut client, status),
            ViewReply::Status(_)
        ));
        drop(client);
        assert!(done.recv_timeout(Duration::from_secs(2)).unwrap().is_ok());
    }
    #[test]
    fn release_ack_retires_only_its_outstanding_renewal_before_slot_reuse() {
        let (mut client, mut peer, done) = start(Limits {
            lease_per_client: 2,
            requests_per_client: 4,
            refresh_ms: 1,
            lease_idle_ms: 60000,
            lease_renew_ms: 20000,
            ..Limits::default()
        });
        handshake(&mut client, &mut peer);
        let a_lease = acquired(
            &mut client,
            &mut peer,
            Lease {
                lease: LeaseId(7),
                key: key(),
                idle_ms: 60000,
            },
        );
        client.begin_view(a_lease.clone());
        let b_lease = acquired(
            &mut client,
            &mut peer,
            Lease {
                lease: LeaseId(8),
                ..a_lease
            },
        );
        let b = client.stage_view(b_lease).unwrap();
        client.shared.leases.lock().unwrap().records[0]
            .as_mut()
            .unwrap()
            .next_renew = Instant::now();
        let (old_renew, wire) = receive(&mut peer);
        assert_eq!(wire["method"], "renew_lease");
        assert_eq!(wire["params"]["lease"], 7);
        client.promote_view(&b).unwrap();
        let (release, wire) = receive(&mut peer);
        assert_eq!(wire["method"], "release_lease");
        assert_eq!(wire["params"]["lease"], 7);
        client.shared.leases.lock().unwrap().records[1]
            .as_mut()
            .unwrap()
            .next_renew = Instant::now();
        respond(&mut peer, release, &());
        let (renew, wire) = receive(&mut peer);
        assert_eq!(wire["method"], "renew_lease");
        assert_eq!(wire["params"]["lease"], 8);
        let live_b = client.shared.live_renewal.load(Ordering::Acquire);
        assert_eq!(
            live_b,
            client.lease_records[1].as_ref().unwrap().acquisition
        );
        assert_eq!(client.shared.internal_ordinary.load(Ordering::Acquire), 2);
        respond(&mut peer, old_renew, &());
        let deadline = Instant::now() + Duration::from_secs(2);
        while client.shared.internal_ordinary.load(Ordering::Acquire) != 1 {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        assert_eq!(client.shared.live_renewal.load(Ordering::Acquire), live_b);
        assert!(client.view_is_valid(&b));
        respond(&mut peer, renew, &());
        drop(client);
        assert!(done.recv_timeout(Duration::from_secs(2)).unwrap().is_ok());
    }
    fn property_reply(peer: &mut UnixStream, id: RequestId, lease: &Lease, name: &str) {
        respond(
            peer,
            id.0,
            &serde_json::json!({"key":lease.key,"data":{"object":{"kind":"instance","raw":0},"geometry":{"availability":"available","bounds":[-50,20,90,70]},"properties":[{"property":"name","value":name}]},"truncated":false,"next":null}),
        );
    }
    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "one socket lifecycle proves exact staged replies, delayed release admission and A-B-A provenance"
    )]
    fn two_socket_scopes_keep_exact_replies_until_targeted_release_ack() {
        let (mut client, mut peer, done) = start(Limits {
            lease_per_client: 2,
            refresh_ms: 1,
            ..Limits::default()
        });
        handshake(&mut client, &mut peer);
        let a_lease = acquired(
            &mut client,
            &mut peer,
            Lease {
                lease: LeaseId(7),
                key: key(),
                idle_ms: 60000,
            },
        );
        let a = client.begin_view(a_lease.clone());
        let a_query = submit_ready(&mut client, &properties_for(&a_lease));
        assert_eq!(receive(&mut peer).0, a_query.0);
        let b_lease = acquired(
            &mut client,
            &mut peer,
            Lease {
                lease: LeaseId(8),
                key: ViewKey {
                    epoch: key().epoch + 1,
                    ..key()
                },
                idle_ms: 60000,
            },
        );
        let b = client.stage_view(b_lease.clone()).unwrap();
        let b_query = client.submit_view(&b, &properties_for(&b_lease)).unwrap();
        assert_eq!(receive(&mut peer).0, b_query.0);
        property_reply(&mut peer, a_query, &a_lease, "old instance");
        let old = completed(&mut client, a_query);
        property_reply(&mut peer, b_query, &b_lease, "new instance");
        let new = completed(&mut client, b_query);
        assert!(client.accept(&a, a_query, &old));
        assert!(client.accept(&b, b_query, &new));
        let ViewReply::Properties(ref old_properties) = old else {
            panic!("missing old properties")
        };
        assert_eq!(
            old_properties.data.properties[0],
            crate::response::Property::Name("old instance".into())
        );
        let status = submit_ready(
            &mut client,
            &Request::SessionStatus(crate::request::SessionStatus {}),
        );
        assert_eq!(receive(&mut peer).0, status.0);
        client.promote_view(&b).unwrap();
        assert_eq!(client.display, Some(b));
        assert!(client.view_is_valid(&b));
        assert!(!client.accept(&a, a_query, &old));
        assert!(client.cached(a_query).is_none());
        assert!(client.cached(b_query).is_some());
        let (release, wire) = receive(&mut peer);
        assert_eq!(wire["method"], "release_lease");
        assert_eq!(wire["params"]["lease"], 7);
        let error = refused(&mut client, &Request::AcquireLatest(AcquireLatest {}));
        assert_eq!(error.kind, ErrorKind::ResourceExhausted);
        assert_eq!(error.message, "client lease limit reached");
        assert!(client.shared.queue.lock().unwrap().commands.is_empty());
        let before = client.retained_bytes();
        client.release_completed(a_query);
        assert_eq!(client.retained_bytes(), before);
        respond(
            &mut peer,
            status.0,
            &crate::response::SessionStatus::query_only(key().session, Some(b.key)),
        );
        let ViewReply::Status(status) = completed(&mut client, status) else {
            panic!("missing independent status")
        };
        assert_eq!(status.key, Some(b.key));
        respond(&mut peer, release, &());
        let deadline = Instant::now() + Duration::from_secs(2);
        while client.shared.signals[0].incarnation.load(Ordering::Acquire) != 0 {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        let c_lease = acquired(
            &mut client,
            &mut peer,
            Lease {
                lease: LeaseId(9),
                ..a_lease
            },
        );
        let c = client.stage_view(c_lease).unwrap();
        assert_eq!(c.key, a.key);
        assert_ne!(c.generation, a.generation);
        assert!(!client.accept(&c, a_query, &old));
        assert!(client.view_is_valid(&b));
        client.abandon_view(&c).unwrap();
        assert!(client.view_is_valid(&b));
        let (release, wire) = receive(&mut peer);
        assert_eq!(wire["method"], "release_lease");
        assert_eq!(wire["params"]["lease"], 9);
        respond(&mut peer, release, &());
        let ViewReply::Properties(ref new_properties) = new else {
            panic!("missing new properties")
        };
        assert_eq!(new_properties.key, b.key);
        assert_eq!(
            new_properties.data.properties[0],
            crate::response::Property::Name("new instance".into())
        );
        drop(old);
        drop(new);
        drop(client);
        assert!(done.recv_timeout(Duration::from_secs(2)).unwrap().is_ok());
    }
    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "one gated socket sequence reconciles retained renewal, reuse and ordinary capacity"
    )]
    fn retired_renewal_keeps_credit_and_allows_only_admitted_other_owner_work() {
        for capacity in [1, 4] {
            let (mut client, mut peer, done) = start(Limits {
                lease_per_client: 2,
                requests_per_client: capacity,
                refresh_ms: 1,
                query_soft_deadline_ms: 200,
                lease_idle_ms: 600_000,
                lease_renew_ms: 300_000,
                ..Limits::default()
            });
            handshake(&mut client, &mut peer);
            let a_lease = acquired(
                &mut client,
                &mut peer,
                Lease {
                    lease: LeaseId(7),
                    key: key(),
                    idle_ms: 600_000,
                },
            );
            let a = client.begin_view(a_lease.clone());
            let b_lease = acquired(
                &mut client,
                &mut peer,
                Lease {
                    lease: LeaseId(8),
                    key: ViewKey {
                        epoch: key().epoch + 1,
                        ..key()
                    },
                    idle_ms: 600_000,
                },
            );
            let b = client.stage_view(b_lease.clone()).unwrap();
            let command = if capacity > 1 {
                let id = submit_ready(
                    &mut client,
                    &Request::CommandRequest(crate::request::CommandRequest {
                        expected: key(),
                        registry_id: "db.stats".into(),
                        params: serde_json::json!({}),
                        knob_overrides: BTreeMap::new(),
                    }),
                );
                assert_eq!(receive(&mut peer).0, id.0);
                Some(id)
            } else {
                None
            };
            client.shared.leases.lock().unwrap().records[0]
                .as_mut()
                .unwrap()
                .next_renew = Instant::now();
            let (a_renew, wire) = receive(&mut peer);
            assert_eq!(wire["method"], "renew_lease");
            assert_eq!(wire["params"]["lease"], 7);
            client.shared.leases.lock().unwrap().records[1]
                .as_mut()
                .unwrap()
                .next_renew = Instant::now();
            let deadline = Instant::now() + Duration::from_secs(2);
            while client.shared.live_renewal.load(Ordering::Acquire)
                == client.lease_records[0].as_ref().unwrap().acquisition
            {
                assert!(Instant::now() < deadline);
                std::thread::yield_now();
            }
            assert!(!client.view_is_valid(&a));
            assert!(client.shared.internal_ordinary.load(Ordering::Acquire) >= 1);
            assert!(
                client.shared.leases.lock().unwrap().records[0]
                    .as_ref()
                    .unwrap()
                    .renewal_pending
            );
            let retained = client.retained_bytes();
            if capacity == 1 {
                assert_eq!(client.shared.internal_ordinary.load(Ordering::Acquire), 1);
                client.shared.leases.lock().unwrap().records[1]
                    .as_mut()
                    .unwrap()
                    .deadline = Instant::now();
                while client.view_is_valid(&b) {
                    assert!(Instant::now() < deadline);
                    std::thread::yield_now();
                }
                let error = client
                    .submit(&Request::SessionStatus(crate::request::SessionStatus {}))
                    .unwrap_err();
                assert_eq!(error.kind, ErrorKind::ResourceExhausted);
                assert_eq!(error.message, "client in-flight request limit reached");
                assert!(!client.closed);
                assert!(!client.shared.stop.load(Ordering::Acquire));
                assert_eq!(client.retained_bytes(), retained);
                respond(&mut peer, a_renew, &());
                for lease in [7, 8] {
                    let (release, wire) = receive(&mut peer);
                    assert_eq!(wire["method"], "release_lease");
                    assert_eq!(wire["params"]["lease"], lease);
                    respond(&mut peer, release, &());
                }
                while client.shared.internal_ordinary.load(Ordering::Acquire) != 0 {
                    assert!(Instant::now() < deadline);
                    std::thread::yield_now();
                }
                let status = submit_ready(
                    &mut client,
                    &Request::SessionStatus(crate::request::SessionStatus {}),
                );
                assert_eq!(receive(&mut peer).0, status.0);
                respond(
                    &mut peer,
                    status.0,
                    &crate::response::SessionStatus::query_only(key().session, Some(b.key)),
                );
                let ViewReply::Status(status) = completed(&mut client, status) else {
                    panic!("lost independent session transport")
                };
                assert_eq!(status.key, Some(b.key));
            } else {
                let (release_a, wire) = receive(&mut peer);
                assert_eq!(wire["method"], "release_lease");
                assert_eq!(wire["params"]["lease"], 7);
                respond(&mut peer, release_a, &());
                let (b_renew, wire) = receive(&mut peer);
                assert_eq!(wire["method"], "renew_lease");
                assert_eq!(wire["params"]["lease"], 8);
                // The worker publishes retirement before separately returning flight credit.
                while client.shared.signals[0].incarnation.load(Ordering::Acquire) != 0
                    || client.shared.internal_ordinary.load(Ordering::Acquire) != 2
                {
                    assert!(Instant::now() < deadline);
                    std::thread::yield_now();
                }
                assert_eq!(client.shared.internal_ordinary.load(Ordering::Acquire), 2);
                let live_b = client.shared.live_renewal.load(Ordering::Acquire);
                assert_eq!(
                    live_b,
                    client.lease_records[1].as_ref().unwrap().acquisition
                );
                client.promote_view(&b).unwrap();
                let c_lease = acquired(
                    &mut client,
                    &mut peer,
                    Lease {
                        lease: LeaseId(9),
                        ..a_lease
                    },
                );
                let c = client.stage_view(c_lease).unwrap();
                let c_deadline = client.shared.leases.lock().unwrap().records[0]
                    .as_ref()
                    .unwrap()
                    .deadline;
                respond(&mut peer, a_renew, &());
                while client.shared.internal_ordinary.load(Ordering::Acquire) != 1 {
                    assert!(Instant::now() < deadline);
                    std::thread::yield_now();
                }
                assert_eq!(
                    client.shared.live_renewal.load(Ordering::Acquire),
                    live_b,
                    "old A terminal cleared B renewal scheduling"
                );
                assert_eq!(
                    client.shared.leases.lock().unwrap().records[0]
                        .as_ref()
                        .unwrap()
                        .deadline,
                    c_deadline
                );
                assert!(client.view_is_valid(&c));
                assert!(client.view_is_valid(&b));
                assert!(!client.view_is_valid(&a));
                let command = command.unwrap();
                respond(
                    &mut peer,
                    command.0,
                    &serde_json::json!({"key":b.key,"command_state":{"view":b.key,"revision":0},"outcome":"accepted","recovery":"not_needed","readiness":"ready","publication":"queued","report":{"availability":"available","data":{"output":{"modules":17},"diagnostics":[],"metrics":[]}}}),
                );
                let ViewReply::Command(terminal) = completed(&mut client, command) else {
                    panic!("lost held engine terminal")
                };
                assert_eq!(terminal.key, Some(b.key));
                let crate::response::CommandReportAvailability::Available { data } =
                    terminal.decode_report().unwrap()
                else {
                    panic!("missing admitted raw report")
                };
                assert_eq!(data.output["modules"], 17);
                respond(&mut peer, b_renew, &());
                client.abandon_view(&c).unwrap();
                let (release, wire) = receive(&mut peer);
                assert_eq!(wire["method"], "release_lease");
                assert_eq!(wire["params"]["lease"], 9);
                respond(&mut peer, release, &());
            }
            drop(client);
            assert!(done.recv_timeout(Duration::from_secs(2)).unwrap().is_ok());
        }
    }
    #[test]
    fn cancelled_completed_acquisition_retires_its_undisclosed_owner() {
        let (mut client, mut peer, done) = start(Limits {
            lease_per_client: 2,
            refresh_ms: 1,
            ..Limits::default()
        });
        handshake(&mut client, &mut peer);
        let id = submit_ready(&mut client, &Request::AcquireLatest(AcquireLatest {}));
        assert_eq!(receive(&mut peer).0, id.0);
        respond(
            &mut peer,
            id.0,
            &Lease {
                lease: LeaseId(7),
                key: key(),
                idle_ms: 60000,
            },
        );
        let deadline = Instant::now() + Duration::from_secs(2);
        while !client
            .shared
            .leases
            .lock()
            .unwrap()
            .records
            .iter()
            .flatten()
            .any(|record| record.role == LeaseRole::Held)
        {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        client.cancel(id);
        assert!(client.poll().is_empty());
        let (release, wire) = receive(&mut peer);
        assert_eq!(wire["method"], "release_lease");
        assert_eq!(wire["params"]["lease"], 7);
        assert_eq!(wire["params"]["key"], serde_json::to_value(key()).unwrap());
        respond(&mut peer, release, &());
        drop(client);
        assert!(done.recv_timeout(Duration::from_secs(2)).unwrap().is_ok());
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
        let lease = acquired(
            &mut client,
            &mut peer,
            Lease {
                lease: LeaseId(1),
                key: key(),
                idle_ms: 60000,
            },
        );
        let display = client.begin_view(lease);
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
            let id = submit_ready(&mut client, &Request::NetQuery(query.clone()));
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
                                technology_layer: Some(3),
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
                    anchor: [10, 20],
                    technology_layer: Some(3)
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
    #[test]
    fn prepared_command_terminal_survives_display_change() {
        let (mut client, mut peer, done) = start(Limits::default());
        handshake(&mut client, &mut peer);
        let acquire = submit_ready(&mut client, &Request::AcquireLatest(AcquireLatest {}));
        assert_eq!(receive(&mut peer).0, acquire.0);
        let lease = Lease {
            lease: LeaseId(7),
            key: key(),
            idle_ms: 60000,
        };
        respond(&mut peer, acquire.0, &lease);
        let deadline = Instant::now() + Duration::from_secs(2);
        while client.pending.contains_key(&acquire) {
            client.poll();
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        let first = client.begin_view(lease.clone());
        let buffer = client.reserve_caller_buffer(4096).unwrap();
        let prepared = client
            .command_preparation(key(), buffer)
            .unwrap()
            .encode(&crate::request::CommandRequest {
                expected: key(),
                registry_id: "db.stats".into(),
                params: serde_json::json!({}),
                knob_overrides: BTreeMap::new(),
            })
            .unwrap();
        let command = client.submit_prepared_command(prepared).unwrap();
        let (id, request) = receive(&mut peer);
        assert_eq!(id, command.0);
        assert_eq!(
            request["params"]["expected"],
            serde_json::to_value(key()).unwrap()
        );
        let second = client.begin_view(lease);
        assert_ne!(first.generation, second.generation);
        respond(
            &mut peer,
            command.0,
            &serde_json::json!({"key":key(),"command_state":{"view":key(),"revision":0},"outcome":"accepted","recovery":"not_needed","readiness":"ready","publication":"queued","report":{"availability":"available","data":{"output":{"modules":17},"diagnostics":[],"metrics":[]}}}),
        );
        let terminal = loop {
            let mut terminal = None;
            for event in client.poll() {
                if let ClientEvent::Response { request, reply } = event {
                    assert_eq!(request, command);
                    terminal = Some(reply.unwrap());
                } else {
                    panic!("unexpected disconnect");
                }
            }
            if let Some(terminal) = terminal {
                break terminal;
            }
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        };
        let ViewReply::Command(terminal) = terminal else {
            panic!("wrong terminal response family");
        };
        assert_eq!(terminal.key, Some(key()));
        let crate::response::CommandReportAvailability::Available { data } =
            terminal.decode_report().unwrap()
        else {
            panic!("report unavailable");
        };
        assert_eq!(data.output["modules"], 17);
        drop(client);
        assert!(done.recv_timeout(Duration::from_secs(2)).unwrap().is_ok());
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
            lease_renew_ms: if renewal_timeout { 10 } else { 1000 },
            lease_idle_ms: 1500,
            ..Limits::default()
        };
        let (mut client, mut peer, done) = start(limits.clone());
        handshake(&mut client, &mut peer);
        let acquire = submit_ready(&mut client, &Request::AcquireLatest(AcquireLatest {}));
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
        let command = submit_ready(
            &mut client,
            &Request::CommandRequest(crate::request::CommandRequest {
                expected: key(),
                registry_id: "db.stats".into(),
                params: serde_json::json!({}),
                knob_overrides: BTreeMap::new(),
            }),
        );
        let (id, request) = receive(&mut peer);
        let renewal = if renewal_timeout {
            let other = receive(&mut peer);
            let ((command_id, command_request), (renewal_id, renewal_request)) = if id == command.0
            {
                ((id, request), other)
            } else {
                (other, (id, request))
            };
            assert_eq!(command_id, command.0);
            assert_eq!(command_request["method"], "command_request");
            assert_ne!(renewal_id, command.0);
            assert_eq!(renewal_request["method"], "renew_lease");
            assert_eq!(renewal_request["params"]["lease"], 7);
            Some(renewal_id)
        } else {
            assert_eq!(id, command.0);
            assert_eq!(request["method"], "command_request");
            // Start expiry and make renewal due after the command owns the wire slot.
            let mut ledger = client.shared.leases.lock().unwrap();
            let record = ledger.records[0].as_mut().unwrap();
            let at = Instant::now();
            record.deadline = at + Duration::from_millis(80);
            record.next_renew = at;
            drop(ledger);
            None
        };
        // Wait for the display to expire, then until an engine cancellation
        // caused by the expiry would be on the socket.
        let guard = Instant::now() + Duration::from_secs(60);
        while client
            .display
            .is_some_and(|view| client.view_is_valid(&view))
        {
            assert!(Instant::now() < guard, "display never expired");
            std::thread::yield_now();
        }
        wait_worker_passes(&client, 3);
        assert!(
            matches!(done.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty)),
            "display lifetime ended the healthy transport"
        );
        assert!(
            !client
                .display
                .is_some_and(|view| client.view_is_valid(&view)),
            "display expiry must remain explicit"
        );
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
            &serde_json::json!({"key":key(),"command_state":{"view":key(),"revision":0},"outcome":"accepted","recovery":"not_needed","readiness":"ready","publication":"queued","report":{"availability":"available","data":{"output":{"modules":1},"diagnostics":[],"metrics":[]}}}),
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
            !client
                .display
                .is_some_and(|view| client.view_is_valid(&view)),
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
        let first = submit_ready(
            &mut client,
            &Request::SessionStatus(crate::request::SessionStatus {}),
        );
        let second = submit_ready(
            &mut client,
            &Request::SessionStatus(crate::request::SessionStatus {}),
        );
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
        let lease = acquired(
            &mut client,
            &mut peer,
            Lease {
                lease: LeaseId(1),
                key: key(),
                idle_ms: 60000,
            },
        );
        client.begin_view(lease);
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
        // The peer reads nothing until the caller and the worker are done, so a
        // call that waits on the peer never returns. The verdict is that both
        // finish while the peer is stalled; the guard only turns such a hang
        // into a failure and is far above any scheduling delay.
        let hang_guard = Duration::from_secs(60);
        let (finished_tx, finished) = std::sync::mpsc::channel();
        let caller = std::thread::spawn(move || {
            let mut first = None;
            for _ in 0..8 {
                // Busy only means the worker holds admission for a moment.
                let request = submit_ready(&mut client, &query);
                first.get_or_insert(request);
            }
            client.cancel(first.unwrap());
            drop(client);
            finished_tx.send(()).unwrap();
        });
        finished
            .recv_timeout(hang_guard)
            .expect("submit, cancel or drop waited on the stalled peer");
        caller.join().unwrap();
        let result = done
            .recv_timeout(hang_guard)
            .expect("worker shutdown waited on the stalled peer");
        assert!(result.is_ok(), "{result:?}");
        drop(peer);
    }
    #[test]
    fn one_frozen_lease_is_renewed_and_its_expiry_is_extended() {
        let limits = Limits {
            refresh_ms: 1,
            // Renewal is due only when the test makes it due below.
            lease_renew_ms: 300_000,
            lease_idle_ms: 600_000,
            ..Limits::default()
        };
        let (mut client, mut peer, done) = start(limits);
        handshake(&mut client, &mut peer);
        let id = submit_ready(&mut client, &Request::AcquireLatest(AcquireLatest {}));
        assert_eq!(receive(&mut peer).0, id.0);
        respond(
            &mut peer,
            id.0,
            &Lease {
                lease: LeaseId(7),
                key: key(),
                idle_ms: 600_000,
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
            idle_ms: 600_000,
        });
        client.shared.leases.lock().unwrap().records[0]
            .as_mut()
            .unwrap()
            .next_renew = Instant::now();
        let (renew_id, request) = receive(&mut peer);
        assert!(renew_id > id.0);
        assert_eq!(request["method"], "renew_lease");
        assert_eq!(request["params"]["lease"], 7);
        let old = fixture_deadline(&client);
        respond(&mut peer, renew_id, &());
        let deadline = Instant::now() + Duration::from_secs(60);
        while fixture_deadline(&client) <= old {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        assert!(client.view_is_valid(client.display.as_ref().unwrap()));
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
        submit_ready(&mut client, &request);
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
        let id = submit_ready(&mut client, &Request::AcquireLatest(AcquireLatest {}));
        assert_eq!(receive(&mut peer).0, id.0);
        let request_observed = Instant::now();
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
            fixture_deadline(&client) <= request_observed + Duration::from_millis(100),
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
            // Renewal is due only when the test makes it due below.
            lease_renew_ms: 300_000,
            lease_idle_ms: 600_000,
            ..Limits::default()
        };
        let (mut client, mut peer, done) = start(limits);
        handshake(&mut client, &mut peer);
        // Busy only means the worker holds admission for a moment.
        let acquire = submit_ready(&mut client, &Request::AcquireLatest(AcquireLatest {}));
        assert_eq!(receive(&mut peer).0, acquire.0);
        respond(
            &mut peer,
            acquire.0,
            &Lease {
                lease: LeaseId(7),
                key: key(),
                idle_ms: 600_000,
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
            idle_ms: 600_000,
        });
        let query = submit_ready(
            &mut client,
            &Request::PropertiesQuery(PropertiesQuery {
                lease: LeaseId(7),
                key: key(),
                object: ObjectId {
                    kind: ObjectKind::Instance,
                    raw: 0,
                },
                limit: 8,
                cursor: None,
            }),
        );
        assert_eq!(receive(&mut peer).0, query.0);
        // The query holds the single ordinary slot. Make the renewal due now,
        // then wait until a renewal that ignored the slot would be on the socket.
        client.shared.leases.lock().unwrap().records[0]
            .as_mut()
            .unwrap()
            .next_renew = Instant::now();
        wait_worker_passes(&client, 3);
        peer.set_nonblocking(true).unwrap();
        let mut byte = [0];
        let read = peer.read(&mut byte);
        assert!(
            read.as_ref()
                .is_err_and(|e| e.kind() == std::io::ErrorKind::WouldBlock),
            "renewal exceeded ordinary capacity: {read:?}"
        );
        peer.set_nonblocking(false).unwrap();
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
                    geometry: crate::response::ObjectGeometry::Available {
                        bounds: [-50, 20, 90, 70],
                    },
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
            // Renewal is due only when the test makes it due below.
            lease_renew_ms: 300_000,
            lease_idle_ms: 600_000,
            ..Limits::default()
        };
        let (mut client, mut peer, done) = start(limits);
        handshake(&mut client, &mut peer);
        let id = submit_ready(&mut client, &Request::AcquireLatest(AcquireLatest {}));
        assert_eq!(receive(&mut peer).0, id.0);
        respond(
            &mut peer,
            id.0,
            &Lease {
                lease: LeaseId(7),
                key: key(),
                idle_ms: 600_000,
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
            idle_ms: 600_000,
        });
        client.shared.leases.lock().unwrap().records[0]
            .as_mut()
            .unwrap()
            .next_renew = Instant::now();
        let old_until = fixture_deadline(&client);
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
        let deadline = Instant::now() + Duration::from_secs(60);
        while fixture_deadline(&client) <= old_until {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        assert!(client.view_is_valid(client.display.as_ref().unwrap()));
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
