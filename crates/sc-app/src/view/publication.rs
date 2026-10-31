//! Bounded publication of immutable database handles.

use std::alloc::Layout;
use std::sync::{
    Arc, Condvar, Mutex, MutexGuard, TryLockError, Weak,
    atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
};
use std::time::{Duration, Instant};

use super::metadata::{FrozenMetadata, FrozenMetadataPolicy, FrozenMetadataRef, MetadataRefusal};
use super::timing_config::{FrozenTimingConfig, ResolvedTimingConfig};
use sc_db::{Db, Snapshot, accounting::AccountingError};
use sc_view::{
    LeaseId, SessionId, ViewKey,
    error::{ErrorKind, ViewError},
    limits::Limits,
};

/// A monotonic clock shared by all catalog operations.
pub trait Clock: Send + Sync + 'static {
    fn now(&self) -> Duration;

    /// Upper bound on requested layouts owned by the clock, excluding its outer Arc.
    ///
    /// The bound covers all reachable owned allocations, including shared backing and
    /// capacity, for the clock's entire lifetime. Interior mutation may not grow the
    /// retained graph beyond it. Return `None` when that bound is unavailable.
    fn retained_bytes(&self) -> Option<usize> {
        None
    }
}
/// Process-local monotonic clock.
pub struct SystemClock(Instant);
impl Default for SystemClock {
    fn default() -> Self {
        #[allow(
            clippy::disallowed_methods,
            reason = "Lease expiry uses a transient monotonic clock, not deterministic outputs"
        )]
        Self(Instant::now())
    }
}
impl Clock for SystemClock {
    fn now(&self) -> Duration {
        self.0.elapsed()
    }

    fn retained_bytes(&self) -> Option<usize> {
        Some(0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClientId(pub u64);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PublicationKind {
    InputReset,
    Accepted,
    Restored,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PublishOutcome {
    Queued,
    Full,
    ResourceExhausted,
    BaselineTooLarge,
    AccountingUnavailable(AccountingError),
    Closed,
    MetadataRefused(MetadataRefusal),
}
#[derive(Clone, Copy, Debug)]
pub struct ViewConfig {
    pub handoff_slots: usize,
    pub anchors: usize,
    pub poll_interval: Duration,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lease {
    pub id: LeaseId,
    pub key: ViewKey,
}
#[derive(Debug)]
pub struct PublishedView {
    key: ViewKey,
    kind: PublicationKind,
    snapshot: Arc<Snapshot>,
    budget: Weak<Shared>,
    metadata: Option<FrozenMetadata>,
}
impl PublishedView {
    /// Exact publication-owned history and analysis configuration, or explicit legacy absence.
    #[must_use]
    pub fn metadata(&self) -> FrozenMetadataRef<'_> {
        self.metadata
            .as_ref()
            .map_or(FrozenMetadataRef::NotCaptured, FrozenMetadata::borrowed)
    }
    #[must_use]
    pub fn key(&self) -> ViewKey {
        self.key
    }
    #[must_use]
    pub fn kind(&self) -> PublicationKind {
        self.kind
    }
    /// Internal queries must not retain or expose cloned snapshot backing.
    #[allow(
        dead_code,
        reason = "query integration uses this borrowed snapshot boundary"
    )]
    #[must_use]
    pub(crate) fn snapshot(&self) -> &Snapshot {
        &self.snapshot
    }

    pub(crate) fn matches_budget(&self, budget: &ViewBudget) -> bool {
        self.budget.ptr_eq(&Arc::downgrade(&budget.shared))
    }
}
struct Candidate {
    key: ViewKey,
    kind: PublicationKind,
    snapshot: Arc<Snapshot>,
    version: u64,
    reset: u64,
    charge: usize,
    metadata: Option<FrozenMetadata>,
}
struct Anchor {
    view: Arc<PublishedView>,
    charge: usize,
}
struct Entry {
    client: ClientId,
    lease: Lease,
    deadline: Duration,
    reset: u64,
    view: Arc<PublishedView>,
}
struct State {
    latest: Option<Arc<PublishedView>>,
    leases: Vec<Entry>,
    processed: u64,
    latest_reset: u64,
    completed: u64,
    scans: u64,
    worker_done: bool,
    next_id: u64,
    next_client: Option<u64>,
}
struct Shared {
    slots: Vec<Mutex<Option<Candidate>>>,
    state: Mutex<State>,
    changed: Condvar,
    version: AtomicU64,
    reset: AtomicU64,
    submitted: AtomicU64,
    bytes: AtomicUsize,
    anchors: AtomicUsize,
    budget: usize,
    fixed: usize,
    anchor_limit: usize,
    lease_limit: usize,
    per_client: usize,
    idle: Duration,
    clock: Arc<dyn Clock>,
    closed: AtomicBool,
    poll: Duration,
    metadata: Option<MetadataPool>,
}
struct MetadataPool {
    slots: Vec<Mutex<Option<FrozenMetadata>>>,
    policy: FrozenMetadataPolicy,
    timing: Option<FrozenTimingConfig>,
}
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}
fn error(kind: ErrorKind, message: &'static str) -> ViewError {
    ViewError::new(kind, message)
}
fn claim(atom: &AtomicUsize, amount: usize, max: usize) -> bool {
    let old = atom.load(Ordering::Acquire);
    let Some(next) = old.checked_add(amount) else {
        return false;
    };
    next <= max
        && atom
            .compare_exchange(old, next, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
}
fn arc_layout<T>() -> Option<usize> {
    Layout::new::<[usize; 2]>()
        .extend(Layout::new::<T>())
        .ok()
        .map(|(l, _)| l.pad_to_align().size())
}

// The pinned Rust implementation uses one boxed pthread value per primitive on Apple;
// Linux uses inline futex primitives. Refuse other compiler/target combinations.
pub(super) fn synchronization_bytes(slots: usize) -> Option<usize> {
    if !sc_db::accounting::supported_layout() {
        return None;
    }
    #[cfg(target_vendor = "apple")]
    {
        let mutex = Layout::new::<libc::pthread_mutex_t>().pad_to_align().size();
        let condvar = Layout::new::<libc::pthread_cond_t>().pad_to_align().size();
        slots
            .checked_add(1)?
            .checked_mul(mutex)?
            .checked_add(condvar)
    }
    #[cfg(target_os = "linux")]
    {
        let _ = slots;
        Some(0)
    }
    #[cfg(not(any(target_vendor = "apple", target_os = "linux")))]
    {
        let _ = slots;
        None
    }
}

fn initialize_synchronization(shared: &Shared) {
    for slot in &shared.slots {
        drop(lock(slot));
    }
    if let Some(pool) = &shared.metadata {
        for slot in &pool.slots {
            drop(lock(slot));
        }
    }
    drop(lock(&shared.state));
    shared.changed.notify_all();
}

/// The producer is single-owner and never locks the catalog or waits for the worker.
pub struct ViewPublisher {
    shared: Arc<Shared>,
    identity: Option<(SessionId, u64)>,
}
impl ViewPublisher {
    pub(crate) fn session_policy(&self) -> Result<FrozenMetadataPolicy, ViewError> {
        if self.identity.is_some()
            || self.shared.version.load(Ordering::Acquire) != 0
            || self.shared.closed.load(Ordering::Acquire)
        {
            return Err(error(
                ErrorKind::InvalidParams,
                "publisher must be fresh and open at Session attachment",
            ));
        }
        self.shared
            .metadata
            .as_ref()
            .map(|pool| pool.policy)
            .ok_or_else(|| {
                error(
                    ErrorKind::InvalidParams,
                    "Session publication requires frozen metadata",
                )
            })
    }
    /// Invalidate freshness without resetting already leased accepted publications.
    pub fn invalidate_current(&mut self) {
        let s = &self.shared;
        match s.version.load(Ordering::Acquire).checked_add(1) {
            Some(version) => s.version.store(version, Ordering::Release),
            None => s.closed.store(true, Ordering::Release),
        }
        s.changed.notify_all();
    }
    /// Request closure without waiting for worker reclamation or joining a thread.
    pub fn finish(&mut self) {
        self.shared.closed.store(true, Ordering::Release);
        self.shared.changed.notify_all();
    }

    /// Publish complete current-step metadata under the same borrow as accounting and capture.
    pub fn try_publish_metadata(
        &mut self,
        db: &Db,
        session: SessionId,
        design: u64,
        kind: PublicationKind,
    ) -> PublishOutcome {
        self.publish(db, session, design, kind, true)
    }
    pub fn try_publish(
        &mut self,
        db: &Db,
        session: SessionId,
        design: u64,
        kind: PublicationKind,
    ) -> PublishOutcome {
        self.publish(db, session, design, kind, false)
    }
    #[allow(
        clippy::too_many_lines,
        reason = "single bounded producer admission before capture"
    )]
    fn publish(
        &mut self,
        db: &Db,
        session: SessionId,
        design: u64,
        kind: PublicationKind,
        metadata: bool,
    ) -> PublishOutcome {
        let s = &self.shared;
        if s.closed.load(Ordering::Acquire) {
            return PublishOutcome::Closed;
        }
        let Some(version) = s.version.load(Ordering::Acquire).checked_add(1) else {
            s.closed.store(true, Ordering::Release);
            return PublishOutcome::Closed;
        };
        s.version.store(version, Ordering::Release);
        let mut slot = None;
        for cell in &s.slots {
            match cell.try_lock() {
                Ok(guard) if guard.is_none() => {
                    slot = Some(guard);
                    break;
                }
                Err(TryLockError::Poisoned(e)) if e.get_ref().is_none() => {
                    slot = Some(e.into_inner());
                    break;
                }
                _ => {}
            }
        }
        let Some(mut slot) = slot else {
            return PublishOutcome::Full;
        };
        let mut buffer = None;
        if metadata {
            let Some(pool) = &s.metadata else {
                return PublishOutcome::MetadataRefused(MetadataRefusal::NotConfigured);
            };
            for cell in &pool.slots {
                let guard = match cell.try_lock() {
                    Ok(guard) => guard,
                    Err(TryLockError::Poisoned(error)) => error.into_inner(),
                    Err(TryLockError::WouldBlock) => continue,
                };
                if let Some(available) = guard.as_ref() {
                    if let Err(reason) = available.validate(db.history_state(), pool.policy) {
                        return PublishOutcome::MetadataRefused(reason);
                    }
                    buffer = Some(guard);
                    break;
                }
            }
            if buffer.is_none() {
                return PublishOutcome::MetadataRefused(MetadataRefusal::Capacity);
            }
        }
        let bound = match db.view_bound() {
            Ok(b) => b,
            Err(e) => return PublishOutcome::AccountingUnavailable(e),
        };
        let Some(charge) = bound
            .core
            .checked_add(bound.library)
            .and_then(|x| x.checked_add(arc_layout::<PublishedView>()?))
        else {
            return PublishOutcome::ResourceExhausted;
        };
        if charge > s.budget - s.fixed {
            return PublishOutcome::BaselineTooLarge;
        }
        if !claim(&s.anchors, 1, s.anchor_limit) {
            return PublishOutcome::ResourceExhausted;
        }
        if !claim(&s.bytes, charge, s.budget) {
            s.anchors.fetch_sub(1, Ordering::AcqRel);
            return PublishOutcome::ResourceExhausted;
        }
        // Only an admitted candidate resets held leases. Every refusal above still
        // invalidates latest through its freshness version, without changing identity.
        let reset = s.reset.load(Ordering::Acquire);
        let reset = if self.identity == Some((session, design)) {
            reset
        } else {
            let Some(reset) = reset.checked_add(1) else {
                s.bytes.fetch_sub(charge, Ordering::AcqRel);
                s.anchors.fetch_sub(1, Ordering::AcqRel);
                s.closed.store(true, Ordering::Release);
                s.changed.notify_all();
                return PublishOutcome::Closed;
            };
            s.reset.store(reset, Ordering::Release);
            self.identity = Some((session, design));
            reset
        };
        let metadata = buffer
            .as_mut()
            .and_then(|slot| slot.take())
            .map(|mut buffer| {
                buffer.fill(db.history_state());
                buffer
            });
        let snapshot = db.capture_view();
        let key = ViewKey {
            session,
            design,
            generation: snapshot.design.generation,
            epoch: snapshot.epoch.0,
            revision: 0,
        };
        *slot = Some(Candidate {
            key,
            kind,
            snapshot,
            version,
            reset,
            charge,
            metadata,
        });
        s.submitted.fetch_add(1, Ordering::Release);
        drop(slot);
        s.changed.notify_all();
        PublishOutcome::Queued
    }
}
impl Drop for ViewPublisher {
    fn drop(&mut self) {
        self.finish();
    }
}

/// Client-side catalog. Only catalog and worker threads take its mutex.
pub struct ViewCatalog {
    shared: Arc<Shared>,
}

/// Credit shared with snapshot publication for query allocations.
#[derive(Clone)]
pub struct ViewBudget {
    shared: Arc<Shared>,
}

/// Credit held until the allocation it covers is destroyed.
pub struct ViewReservation {
    shared: Arc<Shared>,
    bytes: usize,
}

impl ViewBudget {
    /// Current unused credit. Concurrent reservations may change this value.
    #[must_use]
    pub fn available_bytes(&self) -> usize {
        self.shared
            .budget
            .saturating_sub(self.shared.bytes.load(Ordering::Acquire))
    }

    /// Reserve a conservative requested-allocation bound before allocating.
    ///
    /// # Errors
    /// Returns resource exhaustion when the shared budget has insufficient credit.
    pub fn reserve(&self, bytes: usize) -> Result<ViewReservation, ViewError> {
        if !claim(&self.shared.bytes, bytes, self.shared.budget) {
            return Err(error(
                ErrorKind::ResourceExhausted,
                "view byte budget exhausted",
            ));
        }
        Ok(ViewReservation {
            shared: Arc::clone(&self.shared),
            bytes,
        })
    }
}

impl Drop for ViewReservation {
    fn drop(&mut self) {
        self.shared.bytes.fetch_sub(self.bytes, Ordering::AcqRel);
    }
}

impl ViewCatalog {
    pub(super) fn matches_configuration(&self, timing: Option<&ResolvedTimingConfig>) -> bool {
        self.shared.metadata.as_ref().is_none_or(|pool| {
            pool.timing.map(|timing| timing.digest) == timing.map(ResolvedTimingConfig::digest)
        })
    }
    pub(super) fn matches_policy(&self, limits: &Limits) -> bool {
        usize::try_from(limits.view_bytes).ok() == Some(self.shared.budget)
            && usize::try_from(limits.lease_global).ok() == Some(self.shared.lease_limit)
            && usize::try_from(limits.lease_per_client).ok() == Some(self.shared.per_client)
            && Duration::from_millis(limits.lease_idle_ms) == self.shared.idle
    }
    /// Returns the same byte budget used by publication.
    #[must_use]
    pub fn budget(&self) -> ViewBudget {
        ViewBudget {
            shared: Arc::clone(&self.shared),
        }
    }
    /// Construct a catalog and its single producer.
    ///
    /// # Errors
    /// Rejects invalid limits, insufficient bookkeeping budget, allocation or worker startup failure.
    #[allow(
        clippy::too_many_lines,
        reason = "startup validates and reserves the complete fixed budget before allocation"
    )]
    pub fn new(
        limits: &Limits,
        config: ViewConfig,
        clock: Arc<dyn Clock>,
    ) -> Result<(Self, ViewPublisher), ViewError> {
        Self::construct(limits, config, clock, None)
    }
    /// Construct the complete frozen metadata pool before exposing the producer.
    /// # Errors
    /// Rejects mismatched policy, unsupported layouts, insufficient credit and allocation failure.
    pub fn new_with_metadata(
        limits: &Limits,
        config: ViewConfig,
        clock: Arc<dyn Clock>,
        policy: FrozenMetadataPolicy,
        timing: Option<&ResolvedTimingConfig>,
    ) -> Result<(Self, ViewPublisher), ViewError> {
        let expected = FrozenMetadataPolicy::from_limits(limits, policy.accounting_work())?;
        if expected != policy {
            return Err(error(
                ErrorKind::InvalidParams,
                "metadata policy does not match resolved limits",
            ));
        }
        Self::construct(
            limits,
            config,
            clock,
            Some((policy, timing.map(FrozenTimingConfig::from_resolved))),
        )
    }
    #[allow(
        clippy::too_many_lines,
        reason = "startup reserves the complete fixed budget before allocation"
    )]
    fn construct(
        limits: &Limits,
        config: ViewConfig,
        clock: Arc<dyn Clock>,
        metadata: Option<(FrozenMetadataPolicy, Option<FrozenTimingConfig>)>,
    ) -> Result<(Self, ViewPublisher), ViewError> {
        limits.validate_config()?;
        if config.handoff_slots == 0 || config.anchors == 0 || config.poll_interval.is_zero() {
            return Err(error(
                ErrorKind::InvalidParams,
                "invalid publication capacities",
            ));
        }
        let lease_limit = usize::try_from(limits.lease_global).map_err(|_| {
            error(
                ErrorKind::InvalidParams,
                "lease_global exceeds platform capacity",
            )
        })?;
        let per_client = usize::try_from(limits.lease_per_client).map_err(|_| {
            error(
                ErrorKind::InvalidParams,
                "lease_per_client exceeds platform capacity",
            )
        })?;
        let budget = usize::try_from(limits.view_bytes).map_err(|_| {
            error(
                ErrorKind::InvalidParams,
                "view_bytes exceeds platform capacity",
            )
        })?;
        let mutex_slots = config
            .handoff_slots
            .checked_add(if metadata.is_some() {
                config.anchors
            } else {
                0
            })
            .ok_or_else(|| error(ErrorKind::InvalidParams, "metadata mutex count overflows"))?;
        let synchronization = synchronization_bytes(mutex_slots)
            .ok_or_else(|| error(ErrorKind::Unavailable, "unverified synchronization layout"))?;
        let clock_owned = clock.retained_bytes().ok_or_else(|| {
            error(
                ErrorKind::ResourceExhausted,
                "clock retained size unavailable",
            )
        })?;
        let clock_layout = Layout::new::<[usize; 2]>()
            .extend(Layout::for_value(clock.as_ref()))
            .map(|(layout, _)| layout.pad_to_align().size())
            .map_err(|_| error(ErrorKind::ResourceExhausted, "clock retained size overflow"))?;
        let clock_charge = clock_layout
            .checked_add(clock_owned)
            .ok_or_else(|| error(ErrorKind::ResourceExhausted, "clock retained size overflow"))?;
        let metadata_bytes = metadata
            .map_or(Some(0), |(policy, _)| {
                let slots = sc_db::accounting::fresh_vec_layout::<Mutex<Option<FrozenMetadata>>>(
                    config.anchors,
                )
                .ok()?
                .size();
                policy
                    .buffer_bytes()?
                    .checked_mul(config.anchors)?
                    .checked_add(slots)?
                    .checked_add(
                        sc_db::accounting::source_identity_retained_layout()
                            .ok()?
                            .size()
                            .checked_mul(2)?,
                    )
            })
            .ok_or_else(|| {
                error(
                    ErrorKind::Unavailable,
                    "metadata retained layout unavailable",
                )
            })?;
        let bookkeeping = config
            .handoff_slots
            .checked_mul(std::mem::size_of::<Mutex<Option<Candidate>>>())
            .and_then(|v| v.checked_add(config.anchors.checked_mul(std::mem::size_of::<Anchor>())?))
            .and_then(|v| v.checked_add(lease_limit.checked_mul(std::mem::size_of::<Entry>())?))
            .and_then(|v| v.checked_add(arc_layout::<Shared>()?))
            .and_then(|v| v.checked_add(synchronization))
            .and_then(|v| v.checked_add(clock_charge))
            .and_then(|v| v.checked_add(metadata_bytes))
            .ok_or_else(|| {
                error(
                    ErrorKind::InvalidParams,
                    "publication bookkeeping overflows",
                )
            })?;
        if bookkeeping > budget {
            return Err(error(
                ErrorKind::ResourceExhausted,
                "publication bookkeeping or clock exceeds view_bytes",
            ));
        }
        let mut slots = Vec::new();
        slots.try_reserve_exact(config.handoff_slots).map_err(|_| {
            error(
                ErrorKind::ResourceExhausted,
                "cannot allocate handoff slots",
            )
        })?;
        slots.resize_with(config.handoff_slots, || Mutex::new(None));
        let mut leases = Vec::new();
        leases
            .try_reserve_exact(lease_limit)
            .map_err(|_| error(ErrorKind::ResourceExhausted, "cannot allocate leases"))?;
        let mut anchors = Vec::new();
        anchors
            .try_reserve_exact(config.anchors)
            .map_err(|_| error(ErrorKind::ResourceExhausted, "cannot allocate anchors"))?;
        let metadata = if let Some((policy, timing)) = metadata {
            let mut slots = Vec::new();
            slots.try_reserve_exact(config.anchors).map_err(|_| {
                error(
                    ErrorKind::ResourceExhausted,
                    "cannot allocate metadata slots",
                )
            })?;
            if slots.capacity() != config.anchors {
                return Err(error(
                    ErrorKind::ResourceExhausted,
                    "metadata slot capacity differs from audited layout",
                ));
            }
            for index in 0..config.anchors {
                slots.push(Mutex::new(Some(FrozenMetadata::new(
                    index, policy, timing,
                )?)));
            }
            Some(MetadataPool {
                slots,
                policy,
                timing,
            })
        } else {
            None
        };
        let shared = Arc::new(Shared {
            slots,
            state: Mutex::new(State {
                latest: None,
                leases,
                processed: 0,
                latest_reset: 0,
                completed: 0,
                scans: 0,
                worker_done: false,
                next_id: 1,
                next_client: Some(1),
            }),
            changed: Condvar::new(),
            version: AtomicU64::new(0),
            reset: AtomicU64::new(0),
            submitted: AtomicU64::new(0),
            bytes: AtomicUsize::new(bookkeeping),
            anchors: AtomicUsize::new(0),
            budget,
            fixed: bookkeeping,
            anchor_limit: config.anchors,
            lease_limit,
            per_client,
            idle: Duration::from_millis(limits.lease_idle_ms),
            clock,
            closed: AtomicBool::new(false),
            poll: config.poll_interval,
            metadata,
        });
        initialize_synchronization(&shared);
        let worker = Arc::clone(&shared);
        std::thread::Builder::new()
            .name("view-reclamation".into())
            .spawn(move || worker_loop(&worker, &mut anchors))
            .map_err(|_| error(ErrorKind::Unavailable, "cannot start view worker"))?;
        Ok((
            Self {
                shared: Arc::clone(&shared),
            },
            ViewPublisher {
                shared,
                identity: None,
            },
        ))
    }
    pub fn synchronize(&self) {
        let target = self.shared.submitted.load(Ordering::Acquire);
        let mut state = lock(&self.shared.state);
        let scan = state.scans;
        self.shared.changed.notify_all();
        while !state.worker_done && (state.completed < target || state.scans == scan) {
            state = self
                .shared
                .changed
                .wait(state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }
    /// Allocate a connection identity in this catalog's ownership domain.
    ///
    /// # Errors
    /// Returns resource exhaustion when the checked identity space is exhausted.
    pub fn allocate_client(&self) -> Result<ClientId, ViewError> {
        let mut state = lock(&self.shared.state);
        let id = state
            .next_client
            .ok_or_else(|| error(ErrorKind::ResourceExhausted, "client identities exhausted"))?;
        state.next_client = id.checked_add(1);
        Ok(ClientId(id))
    }
    /// Acquire the current canonical view.
    /// Trusted callers must use distinct catalog-allocated client identities.
    /// Explicit identities remain supported for trusted in-process callers and
    /// advance the allocator high-water mark; they confer no remote authority.
    ///
    /// # Errors
    /// Returns unavailable or a lease limit error.
    pub fn acquire_latest(&self, client: ClientId) -> Result<Lease, ViewError> {
        let s = &self.shared;
        let mut state = lock(&s.state);
        if state.next_client.is_some_and(|next| client.0 >= next) {
            state.next_client = client.0.checked_add(1);
        }
        expire(s, &mut state);
        if s.closed.load(Ordering::Acquire) || state.processed != s.version.load(Ordering::Acquire)
        {
            return Err(error(ErrorKind::Unavailable, "latest view unavailable"));
        }
        if state.leases.iter().filter(|e| e.client == client).count() >= s.per_client
            || state.leases.len() == s.lease_limit
        {
            return Err(error(ErrorKind::ResourceExhausted, "lease limit reached"));
        }
        let view = state
            .latest
            .clone()
            .ok_or_else(|| error(ErrorKind::Unavailable, "latest view unavailable"))?;
        let id = state.next_id;
        state.next_id = id
            .checked_add(1)
            .ok_or_else(|| error(ErrorKind::ResourceExhausted, "lease IDs exhausted"))?;
        let deadline = s
            .clock
            .now()
            .checked_add(s.idle)
            .ok_or_else(|| error(ErrorKind::ResourceExhausted, "lease deadline overflow"))?;
        let lease = Lease {
            id: LeaseId(id),
            key: view.key,
        };
        let reset = state.latest_reset;
        state.leases.push(Entry {
            client,
            lease,
            deadline,
            reset,
            view,
        });
        Ok(lease)
    }
    /// Retrieve the exact view named by a lease.
    ///
    /// # Errors
    /// Returns lease expired or stale view.
    pub fn get(&self, id: LeaseId, key: ViewKey) -> Result<Arc<PublishedView>, ViewError> {
        let s = &self.shared;
        let mut state = lock(&s.state);
        expire(s, &mut state);
        let entry = state
            .leases
            .iter()
            .find(|e| e.lease.id == id)
            .ok_or_else(|| error(ErrorKind::LeaseExpired, "lease expired"))?;
        if entry.lease.key != key {
            return Err(error(ErrorKind::StaleView, "view key does not match lease"));
        }
        Ok(Arc::clone(&entry.view))
    }
    /// Extend a live lease.
    ///
    /// # Errors
    /// Returns lease expired or deadline overflow.
    pub fn renew(&self, id: LeaseId) -> Result<(), ViewError> {
        let s = &self.shared;
        let mut state = lock(&s.state);
        expire(s, &mut state);
        let entry = state
            .leases
            .iter_mut()
            .find(|e| e.lease.id == id)
            .ok_or_else(|| error(ErrorKind::LeaseExpired, "lease expired"))?;
        entry.deadline = s
            .clock
            .now()
            .checked_add(s.idle)
            .ok_or_else(|| error(ErrorKind::ResourceExhausted, "lease deadline overflow"))?;
        Ok(())
    }
    /// Release a live lease.
    ///
    /// # Errors
    /// Returns lease expired if the lease is absent.
    pub fn release(&self, id: LeaseId) -> Result<(), ViewError> {
        let s = &self.shared;
        let mut state = lock(&s.state);
        expire(s, &mut state);
        let index = state
            .leases
            .iter()
            .position(|e| e.lease.id == id)
            .ok_or_else(|| error(ErrorKind::LeaseExpired, "lease expired"))?;
        state.leases.swap_remove(index);
        s.changed.notify_all();
        Ok(())
    }
    pub fn disconnect(&self, client: ClientId) {
        let mut state = lock(&self.shared.state);
        state.leases.retain(|e| e.client != client);
        self.shared.changed.notify_all();
    }
}
fn expire(s: &Shared, state: &mut State) {
    let now = s.clock.now();
    let reset = s.reset.load(Ordering::Acquire);
    let closed = s.closed.load(Ordering::Acquire);
    state
        .leases
        .retain(|e| !closed && e.reset == reset && now < e.deadline);
}
fn worker_loop(s: &Arc<Shared>, anchors: &mut Vec<Anchor>) {
    loop {
        for slot in &s.slots {
            let candidate = lock(slot).take();
            if let Some(candidate) = candidate {
                let view = Arc::new(PublishedView {
                    key: candidate.key,
                    kind: candidate.kind,
                    snapshot: candidate.snapshot,
                    budget: Arc::downgrade(s),
                    metadata: candidate.metadata,
                });
                let mut state = lock(&s.state);
                expire(s, &mut state);
                if !s.closed.load(Ordering::Acquire)
                    && candidate.version == s.version.load(Ordering::Acquire)
                    && candidate.reset == s.reset.load(Ordering::Acquire)
                {
                    state.latest = Some(Arc::clone(&view));
                    state.processed = candidate.version;
                    state.latest_reset = candidate.reset;
                }
                anchors.push(Anchor {
                    view,
                    charge: candidate.charge,
                });
                state.completed += 1;
                s.changed.notify_all();
            }
        }
        let mut state = lock(&s.state);
        expire(s, &mut state);
        if s.closed.load(Ordering::Acquire) || state.processed != s.version.load(Ordering::Acquire)
        {
            state.latest = None;
        }
        let mut remaining = anchors.len();
        while remaining > 0 {
            remaining -= 1;
            let mut anchor = anchors.swap_remove(0);
            if Arc::get_mut(&mut anchor.view).is_none() {
                anchors.push(anchor);
                continue;
            }
            match Arc::try_unwrap(anchor.view) {
                Ok(mut view) => {
                    if let Some(mut metadata) = view.metadata.take() {
                        metadata.clear();
                        if let Some(pool) = &s.metadata {
                            let index = metadata.slot;
                            *lock(&pool.slots[index]) = Some(metadata);
                        }
                    }
                    drop(view);
                    s.bytes.fetch_sub(anchor.charge, Ordering::AcqRel);
                    s.anchors.fetch_sub(1, Ordering::AcqRel);
                }
                Err(view) => {
                    anchors.push(Anchor {
                        view,
                        charge: anchor.charge,
                    });
                }
            }
        }
        state.scans = state.scans.wrapping_add(1);
        s.changed.notify_all();
        if s.closed.load(Ordering::Acquire)
            && anchors.is_empty()
            && state.completed == s.submitted.load(Ordering::Acquire)
        {
            if let Some(pool) = &s.metadata {
                for slot in &pool.slots {
                    drop(lock(slot).take());
                }
            }
            state.worker_done = true;
            s.changed.notify_all();
            return;
        }
        let _guard = s
            .changed
            .wait_timeout(state, s.poll)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[global_allocator]
    static ALLOC: sc_alloc_probe::Counting = sc_alloc_probe::Counting::new();

    #[test]
    fn metadata_baseline_charges_measured_label_pool_and_two_source_root_layouts() {
        let limits = Limits {
            page_server_max: 3,
            page_client_request: 3,
            string_bytes: 7,
            ..Limits::default()
        };
        let policy = FrozenMetadataPolicy::from_limits(&limits, 100_000).unwrap();
        let (measured, peak) = sc_alloc_probe::measure_peak(|| {
            let buffer = FrozenMetadata::new(0, policy, None).unwrap();
            let bytes = sc_alloc_probe::current_live_bytes().unwrap();
            drop(buffer);
            bytes
        });
        assert!(peak.valid, "{peak:?}");
        assert_eq!(
            measured,
            3 * std::mem::size_of::<super::super::history::FrozenHistoryEntry>() + 21
        );
        assert_eq!(policy.buffer_bytes(), Some(measured));
        let config = ViewConfig {
            handoff_slots: 1,
            anchors: 2,
            poll_interval: Duration::from_millis(1),
        };
        let (legacy, _publisher) =
            ViewCatalog::new(&limits, config, Arc::new(SystemClock::default())).unwrap();
        let (frozen, _publisher) = ViewCatalog::new_with_metadata(
            &limits,
            config,
            Arc::new(SystemClock::default()),
            policy,
            None,
        )
        .unwrap();
        let slot_bytes = sc_db::accounting::fresh_vec_layout::<Mutex<Option<FrozenMetadata>>>(2)
            .unwrap()
            .size();
        let token_overlap = 2 * sc_db::accounting::source_identity_retained_layout()
            .unwrap()
            .size();
        let synchronization = synchronization_bytes(3).unwrap() - synchronization_bytes(1).unwrap();
        assert_eq!(
            frozen.shared.fixed - legacy.shared.fixed,
            2 * measured + slot_bytes + token_overlap + synchronization
        );
        println!(
            "METADATA_LAYOUT entries=3 label_total=21 buffers=2 buffer_bytes={measured} slots={slot_bytes} token_overlap={token_overlap} synchronization={synchronization} fixed_delta={}",
            frozen.shared.fixed - legacy.shared.fixed
        );
        let tiny = Limits {
            view_bytes: (frozen.shared.fixed - 1) as u64,
            ..limits.clone()
        };
        assert_eq!(
            ViewCatalog::new_with_metadata(
                &tiny,
                config,
                Arc::new(SystemClock::default()),
                policy,
                None
            )
            .err()
            .unwrap()
            .kind,
            ErrorKind::ResourceExhausted
        );
        let overflow = Limits {
            page_server_max: u64::MAX,
            string_bytes: u64::MAX,
            ..limits
        };
        assert!(FrozenMetadataPolicy::from_limits(&overflow, 1).is_err());
    }

    fn setup() -> (Db, ViewCatalog, ViewPublisher) {
        let mut db = Db::new();
        db.configure_view_accounting(100_000);
        let config = ViewConfig {
            handoff_slots: 1,
            anchors: 2,
            poll_interval: Duration::from_millis(1),
        };
        let (catalog, publisher) =
            ViewCatalog::new(&Limits::default(), config, Arc::new(SystemClock::default()))
                .expect("valid view configuration");
        (db, catalog, publisher)
    }

    #[derive(Clone, Copy)]
    enum RefusalGate {
        Metadata,
        Handoff,
        Bytes,
        Anchors,
    }

    #[allow(
        clippy::too_many_lines,
        reason = "one controlled fixture verifies held history through refusal and the eventual identity reset"
    )]
    fn refused_new_identity_preserves_lease_until_retry(gate: RefusalGate) {
        let limits = Limits {
            page_server_max: 1,
            page_client_request: 1,
            string_bytes: 4,
            ..Limits::default()
        };
        let config = ViewConfig {
            handoff_slots: 1,
            anchors: 3,
            poll_interval: Duration::from_millis(1),
        };
        let (catalog, mut publisher) = ViewCatalog::new_with_metadata(
            &limits,
            config,
            Arc::new(SystemClock::default()),
            FrozenMetadataPolicy::from_limits(&limits, 100_000).unwrap(),
            None,
        )
        .unwrap();
        let mut old = Db::new();
        old.configure_view_accounting(100_000);
        let _ = old.begin().commit("old");
        let session = SessionId([9; 16]);
        assert_eq!(
            publisher.try_publish_metadata(&old, session, 1, PublicationKind::Accepted),
            PublishOutcome::Queued
        );
        catalog.synchronize();
        let lease = catalog.acquire_latest(ClientId(1)).unwrap();
        let mut replacement = Db::new();
        replacement.configure_view_accounting(100_000);
        let _ = replacement.begin().commit("new");
        if matches!(gate, RefusalGate::Metadata) {
            let _ = replacement.begin().commit("more");
        }
        let handoff = matches!(gate, RefusalGate::Handoff).then(|| lock(&catalog.shared.slots[0]));
        let credit = matches!(gate, RefusalGate::Bytes).then(|| {
            catalog
                .budget()
                .reserve(catalog.budget().available_bytes())
                .unwrap()
        });
        let anchors = catalog.shared.anchors.load(Ordering::Acquire);
        if matches!(gate, RefusalGate::Anchors) {
            catalog
                .shared
                .anchors
                .store(config.anchors, Ordering::Release);
        }
        let outcome =
            publisher.try_publish_metadata(&replacement, session, 2, PublicationKind::Accepted);
        let expected = match gate {
            RefusalGate::Metadata => PublishOutcome::MetadataRefused(MetadataRefusal::Entries),
            RefusalGate::Handoff => PublishOutcome::Full,
            RefusalGate::Bytes | RefusalGate::Anchors => PublishOutcome::ResourceExhausted,
        };
        assert_eq!(outcome, expected);
        assert_eq!(
            catalog.acquire_latest(ClientId(2)).unwrap_err().kind,
            ErrorKind::Unavailable
        );
        let held = catalog
            .get(lease.id, lease.key)
            .expect("refusal must preserve the accepted catalog lease");
        assert_eq!(held.kind(), PublicationKind::Accepted);
        let FrozenMetadataRef::Captured { history, .. } = held.metadata() else {
            panic!("metadata absent")
        };
        let entry = history.entry(0).unwrap();
        assert_eq!(
            (
                history.len(),
                history.applied(),
                entry.label,
                entry.epoch.0,
                entry.applied
            ),
            (1, 1, "old", 1, true)
        );
        drop(held);
        drop(handoff);
        drop(credit);
        if matches!(gate, RefusalGate::Anchors) {
            catalog.shared.anchors.store(anchors, Ordering::Release);
        }
        if matches!(gate, RefusalGate::Metadata) {
            replacement.start_step();
            let _ = replacement.begin().commit("new");
        }
        catalog.synchronize();
        assert!(catalog.get(lease.id, lease.key).is_ok());
        assert_eq!(
            publisher.try_publish_metadata(&replacement, session, 2, PublicationKind::Accepted),
            PublishOutcome::Queued
        );
        catalog.synchronize();
        assert_eq!(
            catalog.get(lease.id, lease.key).unwrap_err().kind,
            ErrorKind::LeaseExpired
        );
        let next = catalog.acquire_latest(ClientId(2)).unwrap();
        assert_eq!(
            (next.key.session, next.key.design, next.key.revision),
            (session, 2, 0)
        );
        let view = catalog.get(next.id, next.key).unwrap();
        let FrozenMetadataRef::Captured { history, .. } = view.metadata() else {
            panic!("metadata absent")
        };
        assert_eq!(history.entry(0).unwrap().label, "new");
    }

    #[test]
    fn new_identity_metadata_refusal_preserves_catalog_lease_until_successful_retry() {
        refused_new_identity_preserves_lease_until_retry(RefusalGate::Metadata);
    }
    #[test]
    fn new_identity_handoff_refusal_preserves_catalog_lease_until_successful_retry() {
        refused_new_identity_preserves_lease_until_retry(RefusalGate::Handoff);
    }
    #[test]
    fn new_identity_byte_credit_refusal_preserves_catalog_lease_until_successful_retry() {
        refused_new_identity_preserves_lease_until_retry(RefusalGate::Bytes);
    }
    #[test]
    fn new_identity_anchor_refusal_preserves_catalog_lease_until_successful_retry() {
        refused_new_identity_preserves_lease_until_retry(RefusalGate::Anchors);
    }

    #[test]
    fn invalidation_discards_queued_freshness_without_resetting_accepted_leases() {
        let (db, catalog, mut publisher) = setup();
        let session = SessionId([8; 16]);
        assert_eq!(
            publisher.try_publish(&db, session, 1, PublicationKind::Accepted),
            PublishOutcome::Queued
        );
        catalog.synchronize();
        let lease = catalog.acquire_latest(ClientId(1)).unwrap();
        assert_eq!(
            publisher.try_publish(&db, session, 1, PublicationKind::Accepted),
            PublishOutcome::Queued
        );
        let reset = catalog.shared.reset.load(Ordering::Acquire);
        publisher.invalidate_current();
        assert_eq!(catalog.shared.reset.load(Ordering::Acquire), reset);
        catalog.synchronize();
        assert_eq!(
            catalog.acquire_latest(ClientId(2)).unwrap_err().kind,
            ErrorKind::Unavailable
        );
        assert!(catalog.get(lease.id, lease.key).is_ok());
    }

    #[test]
    fn closed_worker_destroys_all_free_and_returned_metadata_before_completion() {
        let mut db = Db::new();
        db.configure_view_accounting(100_000);
        let limits = Limits::default();
        let (catalog, mut publisher) = ViewCatalog::new_with_metadata(
            &limits,
            ViewConfig {
                handoff_slots: 1,
                anchors: 2,
                poll_interval: Duration::from_millis(1),
            },
            Arc::new(SystemClock::default()),
            FrozenMetadataPolicy::from_limits(&limits, 100_000).unwrap(),
            None,
        )
        .unwrap();
        assert_eq!(
            publisher.try_publish_metadata(&db, SessionId([8; 16]), 1, PublicationKind::Accepted),
            PublishOutcome::Queued
        );
        catalog.synchronize();
        let lease = catalog.acquire_latest(ClientId(1)).unwrap();
        let held = catalog.get(lease.id, lease.key).unwrap();
        publisher.finish();
        catalog.synchronize();
        assert!(!lock(&catalog.shared.state).worker_done);
        drop(held);
        catalog.synchronize();
        assert!(lock(&catalog.shared.state).worker_done);
        assert!(
            catalog
                .shared
                .metadata
                .as_ref()
                .unwrap()
                .slots
                .iter()
                .all(|slot| lock(slot).is_none())
        );
        assert_eq!(catalog.shared.anchors.load(Ordering::Acquire), 0);
        assert_eq!(
            catalog.shared.bytes.load(Ordering::Acquire),
            catalog.shared.fixed
        );
    }

    #[test]
    fn occupied_slot_refuses_before_capture_and_invalidates_queued_view() {
        let (db, catalog, mut publisher) = setup();
        let session = SessionId([1; 16]);
        let shared = &catalog.shared;
        let mut slot = lock(&shared.slots[0]);
        let bound = db.view_bound().unwrap();
        let charge = bound.core + bound.library + arc_layout::<PublishedView>().unwrap();
        assert!(claim(&shared.bytes, charge, shared.budget));
        assert!(claim(&shared.anchors, 1, shared.anchor_limit));
        shared.version.store(1, Ordering::Release);
        shared.reset.store(1, Ordering::Release);
        shared.submitted.store(1, Ordering::Release);
        publisher.identity = Some((session, 1));
        *slot = Some(Candidate {
            key: ViewKey {
                session,
                design: 1,
                generation: 0,
                epoch: 0,
                revision: 0,
            },
            kind: PublicationKind::InputReset,
            snapshot: db.capture_view(),
            version: 1,
            reset: 1,
            charge,
            metadata: None,
        });
        let current = db.capture_view();
        let references = Arc::strong_count(&current);
        let epoch = db.snapshot().epoch;
        assert_eq!(
            publisher.try_publish(&db, session, 1, PublicationKind::Accepted),
            PublishOutcome::Full
        );
        assert_eq!(Arc::strong_count(&current), references);
        assert_eq!(db.snapshot().epoch, epoch);
        drop(slot);
        shared.changed.notify_all();
        catalog.synchronize();
        assert_eq!(
            catalog.acquire_latest(ClientId(1)).unwrap_err().kind,
            ErrorKind::Unavailable
        );
        assert_eq!(
            publisher.try_publish(&db, session, 1, PublicationKind::Accepted),
            PublishOutcome::Queued
        );
        catalog.synchronize();
        assert!(catalog.acquire_latest(ClientId(1)).is_ok());
    }

    #[test]
    fn checked_version_exhaustion_closes_without_capture() {
        let (db, catalog, mut publisher) = setup();
        catalog.shared.version.store(u64::MAX, Ordering::Release);
        let snapshot = db.capture_view();
        let references = Arc::strong_count(&snapshot);
        assert_eq!(
            publisher.try_publish(&db, SessionId([1; 16]), 1, PublicationKind::Accepted),
            PublishOutcome::Closed
        );
        assert_eq!(Arc::strong_count(&snapshot), references);
        assert_eq!(
            catalog.acquire_latest(ClientId(1)).unwrap_err().kind,
            ErrorKind::Unavailable
        );
    }
    #[test]
    fn exhausted_byte_credit_refuses_without_capture() {
        let (db, catalog, mut publisher) = setup();
        let shared = &catalog.shared;
        let _state = lock(&shared.state);
        shared.bytes.store(shared.budget, Ordering::Release);
        let snapshot = db.capture_view();
        let references = Arc::strong_count(&snapshot);
        let epoch = db.snapshot().epoch;
        assert_eq!(
            publisher.try_publish(&db, SessionId([1; 16]), 1, PublicationKind::Accepted),
            PublishOutcome::ResourceExhausted
        );
        assert_eq!(Arc::strong_count(&snapshot), references);
        assert_eq!(db.snapshot().epoch, epoch);
        assert_eq!(shared.anchors.load(Ordering::Acquire), 0);
    }

    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "the isolated producer allocation window includes all refusal and close paths"
    )]
    fn producer_allocates_no_memory_after_reservation() {
        const CHILD: &str = "SC_VIEW_ALLOC_TEST_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "view::publication::tests::producer_allocates_no_memory_after_reservation",
                ])
                .env(CHILD, "1")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
        let mut db = Db::new();
        db.configure_view_accounting(100_000);
        let _ = db.begin().commit("éé");
        let policy = FrozenMetadataPolicy::from_limits(
            &Limits {
                page_server_max: 1,
                page_client_request: 1,
                string_bytes: 4,
                ..Limits::default()
            },
            100_000,
        )
        .unwrap();
        let shared = Arc::new(Shared {
            slots: vec![Mutex::new(None)],
            state: Mutex::new(State {
                latest: None,
                leases: Vec::new(),
                processed: 0,
                latest_reset: 0,
                completed: 0,
                scans: 0,
                worker_done: false,
                next_id: 1,
                next_client: Some(1),
            }),
            changed: Condvar::new(),
            version: AtomicU64::new(0),
            reset: AtomicU64::new(0),
            submitted: AtomicU64::new(0),
            bytes: AtomicUsize::new(0),
            anchors: AtomicUsize::new(0),
            budget: usize::MAX,
            fixed: 0,
            anchor_limit: 1,
            lease_limit: 1,
            per_client: 1,
            idle: Duration::from_secs(60),
            clock: Arc::new(SystemClock::default()),
            closed: AtomicBool::new(false),
            poll: Duration::from_secs(1),
            metadata: Some(MetadataPool {
                policy,
                timing: None,
                slots: vec![Mutex::new(Some(
                    FrozenMetadata::new(0, policy, None).unwrap(),
                ))],
            }),
        });
        eprintln!(
            "catalog requested layouts: shared={} shared_arc={} entry={}",
            std::mem::size_of::<Shared>(),
            arc_layout::<Shared>().unwrap(),
            std::mem::size_of::<Entry>()
        );
        ALLOC.reset();
        initialize_synchronization(&shared);
        let initialized = ALLOC.total();
        #[cfg(target_vendor = "apple")]
        let expected = 3 * std::mem::size_of::<libc::pthread_mutex_t>()
            + std::mem::size_of::<libc::pthread_cond_t>();
        #[cfg(target_os = "linux")]
        let expected = 0;
        assert_eq!(initialized, expected);
        let mut publisher = ViewPublisher {
            shared,
            identity: None,
        };
        ALLOC.reset();
        let outcome = publisher.try_publish(&db, SessionId([1; 16]), 1, PublicationKind::Accepted);
        let allocated = ALLOC.total();
        assert_eq!(outcome, PublishOutcome::Queued);
        assert_eq!(allocated, 0);
        ALLOC.reset();
        let refused = publisher.try_publish(&db, SessionId([1; 16]), 1, PublicationKind::Accepted);
        let allocated = ALLOC.total();
        assert_eq!(refused, PublishOutcome::Full);
        assert_eq!(allocated, 0);
        drop(lock(&publisher.shared.slots[0]).take());
        publisher.shared.bytes.store(0, Ordering::Release);
        publisher.shared.anchors.store(0, Ordering::Release);
        ALLOC.reset();
        let outcome =
            publisher.try_publish_metadata(&db, SessionId([1; 16]), 1, PublicationKind::Accepted);
        let allocated = ALLOC.total();
        assert_eq!(outcome, PublishOutcome::Queued);
        assert_eq!(allocated, 0);
        // Test-only cleanup emulates worker return without running a concurrent allocator.
        let mut candidate = lock(&publisher.shared.slots[0]).take().unwrap();
        *lock(&publisher.shared.metadata.as_ref().unwrap().slots[0]) = candidate.metadata.take();
        drop(candidate);
        publisher.shared.bytes.store(0, Ordering::Release);
        publisher.shared.anchors.store(0, Ordering::Release);
        db.start_step();
        let _ = db.begin().commit("ééx");
        let snapshot = db.capture_view();
        let references = Arc::strong_count(&snapshot);
        ALLOC.reset();
        let outcome =
            publisher.try_publish_metadata(&db, SessionId([1; 16]), 1, PublicationKind::Accepted);
        let allocated = ALLOC.total();
        assert_eq!(
            outcome,
            PublishOutcome::MetadataRefused(MetadataRefusal::LabelBytes)
        );
        assert_eq!(allocated, 0);
        assert_eq!(Arc::strong_count(&snapshot), references);
        let _ = db.begin().commit("two");
        ALLOC.reset();
        let outcome =
            publisher.try_publish_metadata(&db, SessionId([1; 16]), 1, PublicationKind::Accepted);
        let allocated = ALLOC.total();
        assert_eq!(
            outcome,
            PublishOutcome::MetadataRefused(MetadataRefusal::Entries)
        );
        assert_eq!(allocated, 0);
        db.start_step();
        let _ = db.begin().commit("ok");
        let shared = Arc::clone(&publisher.shared);
        let pool_slot = lock(&shared.metadata.as_ref().unwrap().slots[0]);
        ALLOC.reset();
        let outcome =
            publisher.try_publish_metadata(&db, SessionId([1; 16]), 1, PublicationKind::Accepted);
        let allocated = ALLOC.total();
        assert_eq!(
            outcome,
            PublishOutcome::MetadataRefused(MetadataRefusal::Capacity)
        );
        assert_eq!(allocated, 0);
        drop(pool_slot);
        shared.anchors.store(1, Ordering::Release);
        ALLOC.reset();
        let outcome =
            publisher.try_publish_metadata(&db, SessionId([1; 16]), 1, PublicationKind::Accepted);
        let allocated = ALLOC.total();
        assert_eq!(outcome, PublishOutcome::ResourceExhausted);
        assert_eq!(allocated, 0);
        shared.anchors.store(0, Ordering::Release);
        shared.bytes.store(usize::MAX, Ordering::Release);
        ALLOC.reset();
        let outcome =
            publisher.try_publish_metadata(&db, SessionId([1; 16]), 1, PublicationKind::Accepted);
        let allocated = ALLOC.total();
        assert_eq!(outcome, PublishOutcome::ResourceExhausted);
        assert_eq!(allocated, 0);
        assert_eq!(shared.anchors.load(Ordering::Acquire), 0);
        assert!(lock(&shared.metadata.as_ref().unwrap().slots[0]).is_some());
        let shared = Arc::clone(&publisher.shared);
        let held = lock(&shared.slots[0]);
        ALLOC.reset();
        publisher.finish();
        let allocated = ALLOC.total();
        assert_eq!(allocated, 0);
        assert!(publisher.shared.closed.load(Ordering::Acquire));
        drop(held);
    }
}
