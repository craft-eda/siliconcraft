//! Bounded local observations from one movable Session producer.

use super::{ViewBudget, ViewReservation};
use crate::Registry;
use sc_api::{
    diag::{Diagnostic, Severity},
    event::DiagnosticToken,
};
use sc_kernel::{
    Job,
    observe::{ObservationRef, ObservationSink, OfferResult},
};
use sc_view::{
    SessionId, Validate, ViewKey,
    error::{ErrorKind, ViewError},
    limits::Limits,
    observation::{
        CurrentObservation, DiagnosticDisposition, DiagnosticId, DiagnosticOrigin, Observation,
        ObservationBody, ObservationProgress, ObservationsQuery, ObservedStepState, SafeDiagnostic,
        StreamState,
    },
    response::{PublicationStatus, Readiness},
};
use serde::{
    Serialize, Serializer,
    ser::{SerializeSeq, SerializeStruct},
};
use std::{
    alloc::Layout,
    sync::{
        Arc, Mutex, MutexGuard, TryLockError,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

fn error(kind: ErrorKind, message: &str) -> ViewError {
    ViewError::new(kind, message)
}
fn layout_error() -> ViewError {
    error(
        ErrorKind::ResourceExhausted,
        "observation layout exceeds platform",
    )
}
fn busy() -> ViewError {
    error(ErrorKind::Busy, "observation snapshot capture is busy")
}
pub(crate) fn readiness(value: crate::session::InteractiveReadiness) -> Readiness {
    use crate::session::InteractiveReadiness as R;
    match value {
        R::Ready => Readiness::Ready,
        R::RecoveryBaselinePending => Readiness::RecoveryBaselinePending,
        R::InvalidCurrent => Readiness::InvalidCurrent,
        R::Unavailable => Readiness::Unavailable,
        R::Ended => Readiness::Ended,
    }
}
pub(crate) fn publication(value: &crate::session::SessionViewStatus) -> PublicationStatus {
    use crate::{session::SessionViewStatus as S, view::PublishOutcome as P};
    match value {
        S::Detached => PublicationStatus::Detached,
        S::Ineligible => PublicationStatus::Ineligible,
        S::Ended => PublicationStatus::Ended,
        S::Publication(outcome) => match outcome {
            P::Queued => PublicationStatus::Queued,
            P::Full => PublicationStatus::HandoffFull,
            P::ResourceExhausted => PublicationStatus::ResourceExhausted,
            P::BaselineTooLarge => PublicationStatus::BaselineTooLarge,
            P::AccountingUnavailable(_) => PublicationStatus::AccountingUnavailable,
            P::MetadataRefused(_) => PublicationStatus::MetadataRefused,
            P::Closed => PublicationStatus::Closed,
        },
    }
}
fn acquired<T>(mutex: &Mutex<T>) -> Option<MutexGuard<'_, T>> {
    match mutex.try_lock() {
        Ok(g) => Some(g),
        Err(TryLockError::Poisoned(e)) => Some(e.into_inner()),
        Err(TryLockError::WouldBlock) => None,
    }
}

/// Fixed strings use only registered static text, code bytes or generated labels.
#[derive(Clone, Copy, Debug)]
enum Text {
    Static(&'static str),
    Code {
        bytes: [u8; 8],
        len: u8,
    },
    Label {
        id: &'static str,
        attempt: u64,
        cap: usize,
    },
}
fn prefix(value: &str, cap: usize) -> &str {
    let mut end = cap.min(value.len());
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    &value[..end]
}
impl Text {
    fn label(id: Option<&'static str>, attempt: u64, cap: usize) -> (Self, bool) {
        let id = id.unwrap_or("step");
        let digits = attempt.checked_ilog10().unwrap_or(0) as usize + 1;
        (
            Self::Label { id, attempt, cap },
            id.len() + 2 + digits > cap,
        )
    }
}
impl Serialize for Text {
    #[allow(
        clippy::items_after_statements,
        reason = "stack label formatter is local to the serializer and owns no backing"
    )]
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Static(value) => s.serialize_str(value),
            Self::Code { bytes, len } => {
                s.serialize_str(std::str::from_utf8(&bytes[..usize::from(*len)]).unwrap_or(""))
            }
            Self::Label { id, attempt, cap } => {
                // A command ID is static; only the numeric suffix needs stack storage.
                let mut digits = [0u8; 20];
                let mut n = *attempt;
                let mut start = digits.len();
                loop {
                    start -= 1;
                    digits[start] = b'0' + (n % 10) as u8;
                    n /= 10;
                    if n == 0 {
                        break;
                    }
                }
                let suffix = std::str::from_utf8(&digits[start..]).unwrap_or("");
                struct Label<'a> {
                    id: &'a str,
                    suffix: &'a str,
                    cap: usize,
                }
                impl std::fmt::Display for Label<'_> {
                    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                        let first = prefix(self.id, self.cap);
                        f.write_str(first)?;
                        let remaining = self.cap - first.len();
                        f.write_str(prefix(".s", remaining))?;
                        f.write_str(prefix(self.suffix, remaining.saturating_sub(2)))
                    }
                }
                s.collect_str(&Label {
                    id,
                    suffix,
                    cap: *cap,
                })
            }
        }
    }
}

#[derive(Clone, Debug)]
struct Summary {
    current: CurrentObservation<Text>,
    job: Option<Job>,
    high: u64,
    stream: StreamState,
    registered_id: Option<&'static str>,
}
#[derive(Debug)]
struct Producer {
    summary: Summary,
    next_attempt: u64,
    boundary: u32,
}
type Record = Observation<Text>;
struct Ring {
    slots: Box<[Option<Record>]>,
    head: usize,
    len: usize,
}
struct Shared {
    session: SessionId,
    producer: Mutex<Producer>,
    cells: [Mutex<Summary>; 2],
    capture: Mutex<()>,
    intent: AtomicBool,
    authoritative: AtomicUsize,
    ring: Mutex<Ring>,
    string_cap: usize,
    capacity: usize,
    budget: ViewBudget,
    _credit: ViewReservation,
}
struct Relay {
    shared: Arc<Shared>,
    registry: Arc<Registry>,
}
impl std::fmt::Debug for Relay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ObservationRelay").finish_non_exhaustive()
    }
}

pub(crate) struct Telemetry;
pub(crate) struct TelemetryWriter {
    shared: Arc<Shared>,
    relay: Option<Box<dyn ObservationSink>>,
}
#[derive(Clone)]
pub(crate) struct TelemetryReader {
    shared: Arc<Shared>,
}

fn arc_bytes<T>() -> Option<usize> {
    Layout::new::<[usize; 2]>()
        .extend(Layout::new::<T>())
        .ok()
        .map(|(l, _)| l.pad_to_align().size())
}
fn fixed_bytes() -> Option<usize> {
    // Four mutexes (producer, two cells, capture) plus the ring mutex. The reused
    // platform certificate includes a conservative extra mutex/condvar allowance.
    arc_bytes::<Shared>()?
        .checked_add(std::mem::size_of::<Relay>())?
        .checked_add(super::publication::synchronization_bytes(5)?)?
        .checked_add(4usize.checked_mul(Job::retained_bytes()?)?)
}
impl Telemetry {
    #[allow(
        clippy::new_ret_no_self,
        reason = "the admitted constructor returns the unique writer and immutable reader as one pair"
    )]
    pub(crate) fn new(
        session: SessionId,
        registry: Arc<Registry>,
        limits: &Limits,
        budget: &ViewBudget,
    ) -> Result<(TelemetryWriter, TelemetryReader), ViewError> {
        let fixed = fixed_bytes().ok_or_else(layout_error)?;
        let cap = usize::try_from(limits.transient_bytes).map_err(|_| layout_error())?;
        let entries = usize::try_from(limits.transient_entries).map_err(|_| layout_error())?;
        let slot = std::mem::size_of::<Option<Record>>();
        let capacity = cap
            .checked_sub(fixed)
            .map(|available| entries.min(available / slot))
            .filter(|n| *n > 0)
            .ok_or_else(|| {
                error(
                    ErrorKind::ResourceExhausted,
                    "transient_bytes cannot hold fixed observation state and one record",
                )
            })?;
        let backing = capacity
            .checked_mul(slot)
            .and_then(|n| n.checked_add(fixed))
            .ok_or_else(layout_error)?;
        let credit = budget.reserve(backing)?;
        let mut slots = Vec::new();
        slots
            .try_reserve_exact(capacity)
            .map_err(|_| layout_error())?;
        slots.resize_with(capacity, || None);
        let summary = Summary {
            current: CurrentObservation {
                attempt: None,
                step: None,
                step_truncated: false,
                state: ObservedStepState::Idle,
                progress: ObservationProgress { done: 0, total: 0 },
                key: None,
                readiness: Readiness::Unavailable,
                publication: PublicationStatus::Detached,
            },
            job: None,
            high: 0,
            stream: StreamState::Live,
            registered_id: None,
        };
        let shared = Arc::new(Shared {
            session,
            producer: Mutex::new(Producer {
                summary: summary.clone(),
                next_attempt: 1,
                boundary: 0,
            }),
            cells: [Mutex::new(summary.clone()), Mutex::new(summary)],
            capture: Mutex::new(()),
            intent: AtomicBool::new(false),
            authoritative: AtomicUsize::new(0),
            ring: Mutex::new(Ring {
                slots: slots.into_boxed_slice(),
                head: 0,
                len: 0,
            }),
            string_cap: usize::try_from(limits.string_bytes.min(4096))
                .map_err(|_| layout_error())?,
            capacity,
            budget: budget.clone(),
            _credit: credit,
        });
        // Apple mutex primitives allocate their platform backing lazily. Admit
        // and initialize every mutex before any relay can enter try_offer.
        drop(acquired(&shared.producer));
        drop(acquired(&shared.cells[0]));
        drop(acquired(&shared.cells[1]));
        drop(acquired(&shared.capture));
        drop(acquired(&shared.ring));
        let relay = Box::new(Relay {
            shared: Arc::clone(&shared),
            registry,
        });
        Ok((
            TelemetryWriter {
                shared: Arc::clone(&shared),
                relay: Some(relay),
            },
            TelemetryReader { shared },
        ))
    }
}

struct Intent<'a>(&'a AtomicBool);
impl Drop for Intent<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}
impl Shared {
    fn publish(&self, summary: &Summary) {
        self.publish_at(summary, || {});
    }
    fn publish_at(&self, summary: &Summary, after_first: impl FnOnce()) {
        self.intent.store(true, Ordering::SeqCst);
        let _intent = Intent(&self.intent);
        let mut boundary = Some(after_first);
        for i in 0..2 {
            if let Some(mut cell) = acquired(&self.cells[i]) {
                *cell = summary.clone();
                self.authoritative.store(i, Ordering::Release);
                drop(cell);
                return;
            }
            if let Some(boundary) = boundary.take() {
                boundary();
            }
        }
        // Only the single admitted capture can hold a cell; intent prevents its
        // successor. No producer or other reader can hold the second cell.
        unreachable!("single observation capture cannot hold both summary cells");
    }
    fn capture(&self) -> Result<Summary, ViewError> {
        self.capture_at(|| {})
    }
    fn capture_at(&self, selected: impl FnOnce()) -> Result<Summary, ViewError> {
        let _capture = acquired(&self.capture).ok_or_else(busy)?;
        if self.intent.load(Ordering::SeqCst) {
            return Err(busy());
        }
        let index = self.authoritative.load(Ordering::Acquire);
        selected();
        let cell = acquired(&self.cells[index]).ok_or_else(busy)?;
        let mut copy = Summary {
            current: cell.current.clone(),
            job: None,
            high: cell.high,
            stream: cell.stream,
            registered_id: cell.registered_id,
        };
        if let Some(job) = &cell.job {
            let progress = job.progress();
            copy.current.progress = ObservationProgress {
                done: progress.done,
                total: progress.total,
            };
        }
        // The query copy owns no Job, including after validation is refused.
        if self.intent.load(Ordering::SeqCst) || self.authoritative.load(Ordering::Acquire) != index
        {
            return Err(busy());
        }
        drop(cell);
        Ok(copy)
    }
}

impl TelemetryWriter {
    pub(crate) fn take_relay(&mut self) -> Option<Box<dyn ObservationSink>> {
        self.relay.take()
    }
    pub(crate) fn restore_relay(&mut self, relay: Option<Box<dyn ObservationSink>>) {
        self.relay = relay;
    }
    fn offer(&mut self, offer: ObservationRef<'_>) {
        if let Some(relay) = &mut self.relay {
            let _ = relay.try_offer(offer);
        }
    }
    pub(crate) fn begin(&mut self, registered_id: Option<&'static str>) {
        let Some(mut p) = acquired(&self.shared.producer) else {
            return;
        };
        p.boundary = 0;
        let attempt = if p.next_attempt < u64::MAX {
            let attempt = p.next_attempt;
            p.next_attempt += 1;
            Some(attempt)
        } else {
            p.summary.stream = StreamState::Exhausted;
            None
        };
        p.summary.job = None;
        p.summary.current.progress = ObservationProgress { done: 0, total: 0 };
        if let Some(attempt) = attempt {
            drop(p);
            self.offer(ObservationRef::BeginAttempt {
                attempt,
                registered_id,
            });
        } else {
            p.summary.current.attempt = None;
            p.summary.current.step = None;
            p.summary.current.step_truncated = false;
            p.summary.current.state = ObservedStepState::Running;
            self.shared.publish(&p.summary);
        }
    }
    pub(crate) fn attach_root(&mut self, job: &Job) {
        if let Some(mut p) = acquired(&self.shared.producer) {
            p.summary.job = Some(job.clone());
            self.shared.publish(&p.summary);
        }
        let progress = job.progress();
        self.offer(ObservationRef::Progress {
            done: progress.done,
            total: progress.total,
        });
    }
    pub(crate) fn authority(
        &mut self,
        key: Option<ViewKey>,
        readiness: Readiness,
        publication: PublicationStatus,
    ) {
        if let Some(mut p) = acquired(&self.shared.producer) {
            p.summary.current.key = key;
            p.summary.current.readiness = readiness;
            p.summary.current.publication = publication;
            self.shared.publish(&p.summary);
        }
    }
    pub(crate) fn finish(&mut self, state: ObservedStepState) {
        let progress =
            acquired(&self.shared.producer).and_then(|p| p.summary.job.as_ref().map(Job::progress));
        if let Some(progress) = progress {
            self.offer(ObservationRef::Progress {
                done: progress.done,
                total: progress.total,
            });
        }
        self.offer(ObservationRef::StepState {
            state: match state {
                ObservedStepState::Idle => sc_kernel::observe::ObservedStepState::Idle,
                ObservedStepState::Running => sc_kernel::observe::ObservedStepState::Running,
                ObservedStepState::Disabled => sc_kernel::observe::ObservedStepState::Disabled,
                ObservedStepState::Ok => sc_kernel::observe::ObservedStepState::Ok,
                ObservedStepState::Failed => sc_kernel::observe::ObservedStepState::Failed,
                ObservedStepState::Ended => sc_kernel::observe::ObservedStepState::Ended,
            },
        });
    }
    pub(crate) fn boundary(&mut self, diagnostic: &Diagnostic) {
        let Some(mut p) = acquired(&self.shared.producer) else {
            return;
        };
        if p.summary.current.attempt.is_none() {
            return;
        }
        if p.boundary == u32::MAX {
            p.summary.stream = StreamState::Exhausted;
            self.shared.publish(&p.summary);
            return;
        }
        let seq = p.boundary;
        p.boundary += 1;
        drop(p);
        self.offer(ObservationRef::DiagnosticFinal {
            origin: sc_kernel::observe::DiagnosticOrigin::Boundary,
            token: DiagnosticToken { task: None, seq },
            code: diagnostic.code().as_str(),
            declared: diagnostic
                .code()
                .severity()
                .unwrap_or(diagnostic.severity()),
            final_severity: Some(diagnostic.severity()),
        });
    }
    pub(crate) fn final_diagnostic(
        &mut self,
        token: DiagnosticToken,
        code: &str,
        declared: Severity,
        final_severity: Option<Severity>,
    ) {
        self.offer(ObservationRef::DiagnosticFinal {
            origin: sc_kernel::observe::DiagnosticOrigin::Env,
            token,
            code,
            declared,
            final_severity,
        });
    }
    pub(crate) fn end(&mut self) {
        let attempted =
            acquired(&self.shared.producer).is_some_and(|p| p.summary.current.attempt.is_some());
        if attempted {
            self.finish(ObservedStepState::Ended);
        }
        if let Some(mut p) = acquired(&self.shared.producer) {
            p.summary.current.state = ObservedStepState::Ended;
            p.summary.current.key = None;
            p.summary.current.readiness = Readiness::Ended;
            p.summary.current.publication = PublicationStatus::Ended;
            p.summary.job = None;
            if p.summary.stream != StreamState::Exhausted {
                p.summary.stream = StreamState::Ended;
            }
            self.shared.publish(&p.summary);
        }
    }
}

impl ObservationSink for Relay {
    #[allow(
        clippy::too_many_lines,
        reason = "closed neutral offer projection and completed watermark publication are one serialized boundary"
    )]
    fn try_offer(&mut self, offer: ObservationRef<'_>) -> OfferResult {
        let Some(mut p) = acquired(&self.shared.producer) else {
            return OfferResult::Dropped;
        };
        let cap = self.shared.string_cap;
        let body = match offer {
            ObservationRef::BeginAttempt {
                attempt,
                registered_id,
            } => {
                let (label, truncated) = Text::label(registered_id, attempt, cap);
                p.summary.current.attempt = Some(attempt);
                p.summary.current.step = Some(label);
                p.summary.current.step_truncated = truncated;
                p.summary.current.state = ObservedStepState::Running;
                p.summary.registered_id = registered_id;
                Some(ObservationBody::StepState {
                    state: ObservedStepState::Running,
                    readiness: p.summary.current.readiness,
                    publication: p.summary.current.publication,
                })
            }
            ObservationRef::Progress { done, total } => {
                p.summary.current.progress = ObservationProgress { done, total };
                Some(ObservationBody::Progress { done, total })
            }
            ObservationRef::StepState { state } => {
                let state = match state {
                    sc_kernel::observe::ObservedStepState::Idle => ObservedStepState::Idle,
                    sc_kernel::observe::ObservedStepState::Running => ObservedStepState::Running,
                    sc_kernel::observe::ObservedStepState::Disabled => ObservedStepState::Disabled,
                    sc_kernel::observe::ObservedStepState::Ok => ObservedStepState::Ok,
                    sc_kernel::observe::ObservedStepState::Failed => ObservedStepState::Failed,
                    sc_kernel::observe::ObservedStepState::Ended => ObservedStepState::Ended,
                };
                p.summary.current.state = state;
                Some(ObservationBody::StepState {
                    state,
                    readiness: p.summary.current.readiness,
                    publication: p.summary.current.publication,
                })
            }
            ObservationRef::DiagnosticPreview(d) => self
                .safe(
                    &p.summary,
                    d.token,
                    d.code,
                    d.declared,
                    DiagnosticOrigin::Env,
                )
                .map(|diagnostic| ObservationBody::DiagnosticPreview { diagnostic }),
            ObservationRef::DiagnosticFinal {
                origin,
                token,
                code,
                declared,
                final_severity,
            } => {
                let origin = match origin {
                    sc_kernel::observe::DiagnosticOrigin::Env => DiagnosticOrigin::Env,
                    sc_kernel::observe::DiagnosticOrigin::Boundary => DiagnosticOrigin::Boundary,
                };
                self.safe(&p.summary, token, code, declared, origin)
                    .map(|diagnostic| ObservationBody::AcceptedDiagnostic {
                        diagnostic,
                        disposition: if final_severity.is_some() {
                            DiagnosticDisposition::Reported
                        } else {
                            DiagnosticDisposition::Suppressed
                        },
                        final_severity,
                    })
            }
        };
        if p.summary.stream == StreamState::Exhausted || p.summary.high == u64::MAX - 1 {
            p.summary.stream = StreamState::Exhausted;
            self.shared.publish(&p.summary);
            return OfferResult::Dropped;
        }
        let sequence = p.summary.high + 1;
        let mut result = OfferResult::Dropped;
        if let Some(body) = body
            && let Some(attempt) = p.summary.current.attempt
            && let Some(mut ring) = acquired(&self.shared.ring)
        {
            let record = Observation {
                sequence,
                attempt: Some(attempt),
                step: p.summary.current.step.unwrap_or(Text::Static("")),
                step_truncated: p.summary.current.step_truncated,
                view: if matches!(
                    &body,
                    ObservationBody::Progress { .. } | ObservationBody::StepState { .. }
                ) {
                    p.summary.current.key
                } else {
                    None
                },
                body,
            };
            let index = (ring.head + ring.len) % ring.slots.len();
            ring.slots[index] = Some(record);
            if ring.len == ring.slots.len() {
                ring.head = (ring.head + 1) % ring.slots.len();
            } else {
                ring.len += 1;
            }
            result = OfferResult::Accepted;
        }
        p.summary.high = sequence;
        self.shared.publish(&p.summary);
        result
    }
}
impl Relay {
    fn safe(
        &self,
        summary: &Summary,
        token: DiagnosticToken,
        code: &str,
        declared: Severity,
        origin: DiagnosticOrigin,
    ) -> Option<SafeDiagnostic<Text>> {
        let bytes = code.as_bytes();
        let letters = bytes.len().checked_sub(4)?;
        if !(2..=4).contains(&letters)
            || bytes.len() > self.shared.string_cap
            || !bytes[..letters].iter().all(u8::is_ascii_uppercase)
            || !bytes[letters..].iter().all(u8::is_ascii_digit)
        {
            return None;
        }
        let mut fixed = [0; 8];
        fixed[..bytes.len()].copy_from_slice(bytes);
        let registered = self.registry.code(code);
        let text = registered.map(|r| r.summary);
        let bounded = text.map(|text| prefix(text, self.shared.string_cap));
        Some(SafeDiagnostic {
            id: DiagnosticId {
                attempt: summary.current.attempt?,
                origin,
                task: token.task,
                seq: token.seq,
            },
            code: Text::Code {
                bytes: fixed,
                len: u8::try_from(bytes.len()).ok()?,
            },
            declared_severity: declared,
            summary: bounded.map(Text::Static),
            summary_truncated: text.zip(bounded).is_some_and(|(a, b)| a.len() != b.len()),
        })
    }
}

/// A separately admitted fixed snapshot; serialization borrows its copied slots.
pub(crate) struct ObservationPageOwner {
    session: SessionId,
    after: u64,
    through: u64,
    first: u64,
    summary: Summary,
    records: Vec<Record>,
    limit: usize,
    _credit: ViewReservation,
}
impl TelemetryReader {
    pub(crate) fn query(
        &self,
        request: &ObservationsQuery,
        limits: &Limits,
        job: &Job,
    ) -> Result<ObservationPageOwner, ViewError> {
        self.query_at(request, limits, job, || {})
    }
    fn query_at(
        &self,
        request: &ObservationsQuery,
        limits: &Limits,
        job: &Job,
        after_summary: impl FnOnce(),
    ) -> Result<ObservationPageOwner, ViewError> {
        request.validate(limits)?;
        if request.session != self.shared.session {
            return Err(error(
                ErrorKind::InvalidRequest,
                "observation session mismatch",
            ));
        }
        let summary = self.shared.capture()?;
        after_summary();
        if request.after > summary.high {
            return Err(error(
                ErrorKind::InvalidParams,
                "observation cursor is ahead of stream",
            ));
        }
        let bytes = self
            .shared
            .capacity
            .checked_mul(std::mem::size_of::<Record>())
            .and_then(|n| n.checked_add(std::mem::size_of::<ObservationPageOwner>()))
            .ok_or_else(layout_error)?;
        let credit = self.shared.budget.reserve(bytes)?;
        let mut records = Vec::new();
        records
            .try_reserve_exact(self.shared.capacity)
            .map_err(|_| layout_error())?;
        {
            let ring = acquired(&self.shared.ring).ok_or_else(busy)?;
            for i in 0..ring.len {
                job.check()
                    .map_err(|_| error(ErrorKind::Cancelled, "view query cancelled"))?;
                if let Some(record) = &ring.slots[(ring.head + i) % ring.slots.len()]
                    && record.sequence <= summary.high
                {
                    records.push(record.clone());
                }
            }
        }
        let first = records.first().map_or(summary.high + 1, |r| r.sequence);
        let mut page = ObservationPageOwner {
            session: request.session,
            after: request.after,
            through: request.after,
            first,
            summary,
            records,
            limit: request.limit as usize,
            _credit: credit,
        };
        page.through = page.covered();
        Ok(page)
    }
}
impl ObservationPageOwner {
    fn visit(&self, mut emit: impl FnMut(Record)) {
        let mut cursor = self.after;
        let mut count = 0;
        for record in self.records.iter().filter(|r| r.sequence > self.after) {
            if count == self.limit {
                return;
            }
            if record.sequence > cursor + 1 {
                emit(Self::gap(cursor + 1, record.sequence - 1));
                count += 1;
                if count == self.limit {
                    return;
                }
            }
            emit(record.clone());
            count += 1;
            cursor = record.sequence;
        }
        if count < self.limit && cursor < self.summary.high {
            emit(Self::gap(cursor + 1, self.summary.high));
        }
    }
    fn gap(first: u64, last: u64) -> Record {
        Observation {
            sequence: last,
            attempt: None,
            step: Text::Static(""),
            step_truncated: false,
            view: None,
            body: ObservationBody::Gap { first, last },
        }
    }
    fn covered(&self) -> u64 {
        let mut through = self.after;
        self.visit(|r| through = r.sequence);
        through
    }
    pub(super) fn shorten(&mut self) -> bool {
        let mut count = 0;
        self.visit(|_| count += 1);
        if count <= 1 {
            return false;
        }
        self.limit = count - 1;
        self.through = self.covered();
        true
    }
}
impl Serialize for ObservationPageOwner {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        struct Records<'a>(&'a ObservationPageOwner);
        impl Serialize for Records<'_> {
            fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                let mut seq = s.serialize_seq(None)?;
                let mut result = Ok(());
                self.0.visit(|r| {
                    if result.is_ok() {
                        result = seq.serialize_element(&r);
                    }
                });
                result?;
                seq.end()
            }
        }
        let mut page = s.serialize_struct("ObservationPage", 10)?;
        page.serialize_field("session", &self.session)?;
        page.serialize_field("after", &self.after)?;
        page.serialize_field("through", &self.through)?;
        page.serialize_field("first_sequence", &self.first)?;
        page.serialize_field("last_sequence", &self.summary.high)?;
        page.serialize_field("dropped_before", &(self.first - 1))?;
        page.serialize_field("stream_state", &self.summary.stream)?;
        page.serialize_field("current", &self.summary.current)?;
        page.serialize_field("records", &Records(self))?;
        page.serialize_field("more", &(self.through < self.summary.high))?;
        page.end()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view::{SystemClock, ViewCatalog, ViewConfig};
    use std::{sync::Arc, time::Duration};

    fn registry() -> Arc<Registry> {
        Arc::new(Registry::standard(&crate::BuildId::from_parts("0.0.0", None, false)).unwrap())
    }

    #[derive(serde::Deserialize, schemars::JsonSchema)]
    struct NoParams {}
    struct Deterministic;
    impl sc_api::command::Command<sc_kernel::Ctx> for Deterministic {
        type Params = NoParams;
        type Output = Vec<u64>;
        fn meta(&self) -> sc_api::command::CommandMeta {
            sc_api::command::CommandMeta::new(
                "observe.deterministic",
                "Exercise deterministic observation attachment.",
                sc_api::command::CommandKind::Mutation,
                sc_api::command::Stability::Experimental,
                &[],
                &[],
            )
            .with_stub_help()
        }
        fn run(&self, ctx: &mut sc_kernel::Ctx, _: NoParams) -> Result<Vec<u64>, Diagnostic> {
            let values = sc_kernel::try_map(&[1u64, 2, 3, 4], |_, key| {
                Ok(ctx.env.rng(sc_kernel::TaskKey(*key)).next_u64())
            })?;
            ctx.env.job.set_total(10);
            ctx.env.job.charge(3)?;
            ctx.env.job.child(None).charge(5)?;
            let mut tx = ctx.db.begin();
            tx.add_module("fixed_module");
            let _ = tx.commit("deterministic command");
            ctx.env.emit(
                Diagnostic::new(sc_api::diag::API0005, "secret original message /input/path")
                    .with_payload(serde_json::json!({"secret":"/absolute/input/path"})),
            );
            ctx.env.events.metric(None, "root_work", 3.0);
            Ok(values)
        }
    }

    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "one exact byte comparison covers observation modes, thread counts and all deterministic authorities"
    )]
    fn observation_preserves_canonical_bytes_and_terminal_report() {
        use crate::{
            rundir::RunDir,
            session::{Session, SessionHistoryPolicy},
            sink::{Sink, jsonl::JsonlSink},
            store::CheckpointStore,
        };
        use sc_api::{command::Registry as _, knob::KnobValue};
        let build = crate::BuildId::from_parts("0.0.0", Some("abc"), false);
        let reg = Arc::new(
            Registry::standard_with_extra(&build, |r| r.add(Box::new(Deterministic))).unwrap(),
        );
        let mut baseline: Option<Vec<(String, Vec<u8>)>> = None;
        for threads in [1, 4] {
            let mut replay_baseline: Option<Vec<u8>> = None;
            for mode in ["off", "on", "full", "stopped"] {
                let limits = Limits {
                    transient_entries: if mode == "full" { 1 } else { 1024 },
                    ..Limits::default()
                };
                let (catalog, publisher) = ViewCatalog::new_with_metadata(
                    &limits,
                    ViewConfig {
                        handoff_slots: 2,
                        anchors: 4,
                        poll_interval: Duration::from_millis(1),
                    },
                    Arc::new(SystemClock::default()),
                    crate::view::metadata::FrozenMetadataPolicy::from_limits(&limits, 100_000)
                        .unwrap(),
                    None,
                )
                .unwrap();
                let directory = tempfile::tempdir().unwrap();
                let run = RunDir::create(&directory.path().join("run")).unwrap();
                let workers = sc_worker::Workers::default();
                let options = crate::prepare::RunOptions {
                    from: None,
                    to: None,
                    set: vec![
                        ("run.threads".into(), KnobValue::Int(threads)),
                        ("run.seed".into(), KnobValue::Int(20_261_025)),
                    ],
                    hermetic: false,
                    python: false,
                    build: build.clone(),
                    workers: workers.clone(),
                };
                let mut session = Session::new(Arc::clone(&reg), build.clone(), &workers)
                    .unwrap()
                    .with_views(publisher)
                    .unwrap();
                session
                    .replace_store(Box::new(CheckpointStore::new(
                        &run, None, &build, &workers, false,
                    )))
                    .unwrap();
                session
                    .enable_interactive(SessionHistoryPolicy::new(4, 1_048_576).unwrap())
                    .unwrap();
                let reader = if mode == "off" {
                    None
                } else {
                    let (writer, reader) = Telemetry::new(
                        session.view_session().unwrap(),
                        Arc::clone(&reg),
                        &limits,
                        &catalog.budget(),
                    )
                    .unwrap();
                    session.attach_observations(writer);
                    Some(reader)
                };
                let step = crate::flow::Step {
                    path: crate::flow::StepPath::parse("secret_user_label").unwrap(),
                    command: "observe.deterministic".into(),
                    params: serde_json::json!({}),
                    knobs: toml::Table::new(),
                    enabled: true,
                    input: None,
                    pre: vec![],
                    post: vec![],
                };
                let events = directory.path().join("events.jsonl");
                let mut sinks: Vec<Box<dyn Sink>> =
                    vec![Box::new(JsonlSink::create(&events).unwrap())];
                #[cfg(feature = "parquet")]
                let metrics = directory.path().join("metrics.parquet");
                #[cfg(feature = "parquet")]
                sinks.push(Box::new(
                    crate::sink::parquet::ParquetSink::create(&metrics).unwrap(),
                ));
                let held = if mode == "full" {
                    Some(acquired(&reader.as_ref().unwrap().shared.ring).unwrap())
                } else {
                    None
                };
                let result = session
                    .run_interactive(
                        session.canonical_command_key().unwrap(),
                        step,
                        &options,
                        &mut sinks,
                    )
                    .unwrap();
                drop(held);
                drop(sinks);
                assert_eq!(
                    result.disposition,
                    crate::session::InteractiveDisposition::Accepted
                );
                assert_eq!(
                    result.diagnostics[0].message,
                    "secret original message /input/path"
                );
                let terminal = serde_json::to_vec(&(
                    result.output,
                    &result.diagnostics,
                    &result.events,
                    &result.metrics,
                ))
                .unwrap();
                let record = &session.interactive_history().unwrap().records()[0];
                if let Some(expected) = &replay_baseline {
                    assert_eq!(
                        record.encoded_replay(),
                        expected,
                        "exact replay mode={mode}, threads={threads}"
                    );
                } else {
                    replay_baseline = Some(record.encoded_replay().to_vec());
                }
                let mut data = vec![
                    ("terminal".to_owned(), terminal),
                    ("events.jsonl".into(), std::fs::read(events).unwrap()),
                    ("replay".into(), record.encoded_replay().to_vec()),
                    ("hash".into(), record.after_hash.0.0.to_vec()),
                    (
                        "history".into(),
                        format!("{:?}", session.db().history()).into_bytes(),
                    ),
                ];
                #[cfg(feature = "parquet")]
                data.push(("metrics.parquet".into(), std::fs::read(metrics).unwrap()));
                let mut checkpoints = std::fs::read_dir(directory.path().join("run/checkpoints"))
                    .unwrap()
                    .map(|e| e.unwrap().path())
                    .collect::<Vec<_>>();
                checkpoints.sort();
                for path in checkpoints {
                    if path.is_file() {
                        data.push((
                            path.file_name().unwrap().to_str().unwrap().into(),
                            std::fs::read(&path).unwrap(),
                        ));
                    }
                }
                if mode == "on" {
                    let reader = reader.as_ref().unwrap();
                    let page = reader
                        .query(
                            &ObservationsQuery {
                                session: reader.shared.session,
                                after: 0,
                                limit: 100,
                            },
                            &limits,
                            &Job::default(),
                        )
                        .unwrap();
                    let text = serde_json::to_string(&page).unwrap();
                    assert!(!text.contains("secret_user_label"));
                    assert!(!text.contains("/input/path"));
                    assert_eq!(
                        page.summary.current.progress,
                        ObservationProgress { done: 3, total: 10 }
                    );
                }
                if let Some(baseline) = &baseline {
                    for ((name, bytes), (expected_name, expected)) in data.iter().zip(baseline) {
                        assert_eq!(name, expected_name);
                        if name == "replay" && threads == 4 {
                            let actual: crate::session::ReplayEnvelope =
                                serde_json::from_slice(bytes).unwrap();
                            let mut expected: crate::session::ReplayEnvelope =
                                serde_json::from_slice(expected).unwrap();
                            let setting = expected
                                .execution
                                .set
                                .iter_mut()
                                .find(|(name, _)| name == "run.threads")
                                .unwrap();
                            assert_eq!(setting.1, KnobValue::Int(1));
                            setting.1 = KnobValue::Int(4);
                            assert_eq!(
                                serde_json::to_value(actual).unwrap(),
                                serde_json::to_value(expected).unwrap()
                            );
                            continue;
                        }
                        assert!(
                            bytes == expected,
                            "artifact={name}, mode={mode}, threads={threads}, actual={}, expected={}",
                            blake3::hash(bytes),
                            blake3::hash(expected)
                        );
                    }
                } else {
                    baseline = Some(data);
                }
                session.end_views();
            }
        }
    }

    fn fixture(entries: u64) -> (TelemetryWriter, TelemetryReader, Limits) {
        let limits = Limits {
            transient_entries: entries,
            ..Limits::default()
        };
        let (catalog, _publisher) = ViewCatalog::new(
            &limits,
            ViewConfig {
                handoff_slots: 2,
                anchors: 4,
                poll_interval: Duration::from_millis(1),
            },
            Arc::new(SystemClock::default()),
        )
        .unwrap();
        let registry = Arc::new(
            Registry::standard(&crate::BuildId::from_parts("0.0.0", None, false)).unwrap(),
        );
        let (writer, reader) =
            Telemetry::new(SessionId([4; 16]), registry, &limits, &catalog.budget()).unwrap();
        (writer, reader, limits)
    }

    #[test]
    fn observation_reader_and_page_do_not_retain_registry_baseline() {
        let (_, baseline, limits) = fixture(4);
        let registry = Arc::new(
            Registry::standard(&crate::BuildId::from_parts("0.0.0", None, false)).unwrap(),
        );
        let weak = Arc::downgrade(&registry);
        let (mut writer, reader) = Telemetry::new(
            SessionId([6; 16]),
            Arc::clone(&registry),
            &limits,
            &baseline.shared.budget,
        )
        .unwrap();
        drop(registry);
        writer.begin(Some("db.stats"));
        writer.boundary(&Diagnostic::new(
            sc_api::diag::API0005,
            "secret original text",
        ));
        writer.finish(ObservedStepState::Ok);
        let page = reader
            .query(
                &ObservationsQuery {
                    session: reader.shared.session,
                    after: 0,
                    limit: 4,
                },
                &limits,
                &Job::default(),
            )
            .unwrap();
        drop(writer);
        assert!(
            weak.upgrade().is_none(),
            "immutable reader prolonged the dynamic registry baseline"
        );
        let text = serde_json::to_string(&page).unwrap();
        assert!(text.contains("API0005"));
        assert!(text.contains("db.stats.s1"));
        assert!(!text.contains("secret original"));
        let value: sc_view::observation::ObservationPage = serde_json::from_str(&text).unwrap();
        let ObservationBody::AcceptedDiagnostic { diagnostic, .. } = &value.records[1].body else {
            panic!("missing safe receipt")
        };
        assert!(diagnostic.summary.is_some());
        assert_eq!(
            reader.shared.capture().unwrap().current.state,
            ObservedStepState::Ok
        );
    }

    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "one root buffer witnesses receiver token assignment and disjoint boundary identities"
    )]
    fn observation_tokens_survive_root_append_and_boundary_origin() {
        use sc_api::{
            event::{EventBuf, TaskKey},
            knob::{KnobValue, KnobValues},
        };
        let (mut writer, reader, limits) = fixture(32);
        writer.begin(Some("db.stats"));
        let mut env = sc_kernel::Env::default();
        writer.attach_root(&env.job);
        env.observations = writer.take_relay();
        env.emit(Diagnostic::new(sc_api::diag::API0005, "duplicate secret"));
        env.events.diag(
            Some(TaskKey(7)),
            Diagnostic::new(sc_api::diag::API0005, "duplicate secret"),
        );
        let mut source = EventBuf::default();
        source.diag(
            None,
            Diagnostic::new(sc_api::diag::API0005, "duplicate secret"),
        );
        source.diag(
            Some(TaskKey(7)),
            Diagnostic::new(sc_api::diag::API0005, "duplicate secret"),
        );
        env.events.append(source);
        writer.restore_relay(env.observations.take());
        let (diagnostics, _) = env.events.take_sorted();
        let mut values = KnobValues::new();
        values.insert(
            "diag.policy".into(),
            KnobValue::Map([("API0005".into(), "allow".into())].into()),
        );
        values.insert("diag.deny_warnings".into(), KnobValue::Bool(false));
        let policy = crate::policy::Policy::from_knobs(&values, &registry()).unwrap();
        for (task, seq, diagnostic) in diagnostics {
            let declared = diagnostic.severity();
            let applied = policy.apply(diagnostic);
            writer.final_diagnostic(
                DiagnosticToken { task, seq },
                "API0005",
                declared,
                applied.as_ref().map(Diagnostic::severity),
            );
        }
        writer.boundary(&Diagnostic::new(
            sc_api::diag::API0001,
            "late boundary secret",
        ));
        let page = reader
            .query(
                &ObservationsQuery {
                    session: reader.shared.session,
                    after: 0,
                    limit: 32,
                },
                &limits,
                &Job::default(),
            )
            .unwrap();
        let page: sc_view::observation::ObservationPage =
            serde_json::from_slice(&serde_json::to_vec(&page).unwrap()).unwrap();
        let finals = page
            .records
            .iter()
            .filter_map(|r| match &r.body {
                ObservationBody::AcceptedDiagnostic {
                    diagnostic,
                    disposition,
                    final_severity,
                } => Some((diagnostic.id, *disposition, *final_severity)),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(finals.len(), 5);
        let ids = finals
            .iter()
            .map(|(id, _, _)| (id.origin, id.task, id.seq))
            .collect::<Vec<_>>();
        assert_eq!(
            ids,
            [
                (DiagnosticOrigin::Env, None, 0),
                (DiagnosticOrigin::Env, None, 1),
                (DiagnosticOrigin::Env, Some(TaskKey(7)), 0),
                (DiagnosticOrigin::Env, Some(TaskKey(7)), 1),
                (DiagnosticOrigin::Boundary, None, 0)
            ]
        );
        for (id, disposition, severity) in &finals[..4] {
            assert_eq!(id.attempt, 1);
            assert_eq!(
                (*disposition, *severity),
                (DiagnosticDisposition::Suppressed, None)
            );
        }
        assert_eq!(
            (finals[4].1, finals[4].2),
            (DiagnosticDisposition::Reported, Some(Severity::Error))
        );
        let previews = page
            .records
            .iter()
            .filter_map(|r| match &r.body {
                ObservationBody::DiagnosticPreview { diagnostic } => Some(diagnostic.id),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(previews, [finals[0].0]);
    }

    #[test]
    fn observation_attempted_sequence_gap_pages() {
        let (mut writer, reader, limits) = fixture(4);
        writer.begin(Some("db.stats"));
        let hold = reader.shared.ring.lock().unwrap();
        writer.offer(ObservationRef::Progress { done: 1, total: 5 });
        drop(hold);
        writer.offer(ObservationRef::Progress { done: 2, total: 5 });
        let page = reader
            .query(
                &ObservationsQuery {
                    session: reader.shared.session,
                    after: 0,
                    limit: 4,
                },
                &limits,
                &Job::default(),
            )
            .unwrap();
        let page: sc_view::observation::ObservationPage =
            serde_json::from_slice(&serde_json::to_vec(&page).unwrap()).unwrap();
        assert_eq!(page.last_sequence, 3);
        assert_eq!(page.through, 3);
        assert!(!page.more);
        assert!(matches!(
            page.records[1].body,
            ObservationBody::Gap { first: 2, last: 2 }
        ));
        let error = reader
            .query(
                &ObservationsQuery {
                    session: reader.shared.session,
                    after: 4,
                    limit: 1,
                },
                &limits,
                &Job::default(),
            )
            .err()
            .unwrap();
        assert_eq!(error.kind, ErrorKind::InvalidParams);
        assert_eq!(error.message, "observation cursor is ahead of stream");
    }

    #[test]
    fn observation_root_progress_keeps_child_independent() {
        let (mut writer, reader, limits) = fixture(4);
        writer.begin(Some("db.stats"));
        let root = Job::default();
        writer.attach_root(&root);
        root.set_total(10);
        root.charge(3).unwrap();
        root.child(None).charge(5).unwrap();
        let page = reader
            .query(
                &ObservationsQuery {
                    session: reader.shared.session,
                    after: 0,
                    limit: 4,
                },
                &limits,
                &Job::default(),
            )
            .unwrap();
        let page: sc_view::observation::ObservationPage =
            serde_json::from_slice(&serde_json::to_vec(&page).unwrap()).unwrap();
        assert_eq!(
            page.current.progress,
            ObservationProgress { done: 3, total: 10 }
        );
        assert_eq!(page.current.state, ObservedStepState::Running);
        assert_eq!(page.records.len(), 2);
    }

    #[test]
    fn observation_summary_handoff_cannot_lose_final() {
        let (mut writer, reader, _) = fixture(2);
        writer.begin(Some("db.stats"));
        let mut summary = acquired(&reader.shared.producer).unwrap().summary.clone();
        summary.current.state = ObservedStepState::Ok;
        summary.high = 9;
        let q1 = acquired(&reader.shared.capture).unwrap();
        let a = acquired(&reader.shared.cells[0]).unwrap();
        reader.shared.publish_at(&summary, || {
            drop(a);
            drop(q1);
            let error = reader.shared.capture().unwrap_err();
            assert_eq!(error.kind, ErrorKind::Busy);
            assert_eq!(error.message, "observation snapshot capture is busy");
        });
        let final_summary = reader.shared.capture().unwrap();
        assert_eq!(final_summary.high, 9);
        assert_eq!(final_summary.current.state, ObservedStepState::Ok);
        assert!(!reader.shared.intent.load(Ordering::SeqCst));
        assert_eq!(reader.shared.authoritative.load(Ordering::Acquire), 1);
    }

    #[test]
    fn observation_capture_rechecks_selected_latest() {
        let (mut writer, reader, _) = fixture(2);
        writer.begin(Some("db.stats"));
        let mut summary = acquired(&reader.shared.producer).unwrap().summary.clone();
        summary.high = 99;
        summary.current.state = ObservedStepState::Failed;
        let result = reader.shared.capture_at(|| {
            let old = acquired(&reader.shared.cells[0]).unwrap();
            reader.shared.publish(&summary);
            drop(old);
        });
        let error = result.unwrap_err();
        assert_eq!(error.kind, ErrorKind::Busy);
        assert_eq!(error.message, "observation snapshot capture is busy");
        assert_eq!(reader.shared.capture().unwrap().high, 99);
    }

    #[test]
    fn observation_poison_unwind_and_last_job_owner() {
        let (mut writer, reader, _) = fixture(2);
        writer.begin(Some("db.stats"));
        let job = Job::default();
        writer.attach_root(&job);
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = reader.shared.cells[0].lock().unwrap();
            panic!("poison selected cell");
        }));
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = reader.shared.capture.lock().unwrap();
            panic!("poison capture guard");
        }));
        writer.offer(ObservationRef::Progress { done: 2, total: 3 });
        assert_eq!(reader.shared.capture().unwrap().high, 3);
        let held = acquired(&reader.shared.cells[0]).unwrap();
        let summary = acquired(&reader.shared.producer).unwrap().summary.clone();
        let unwind = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            reader
                .shared
                .publish_at(&summary, || panic!("observation-only publication hook"));
        }));
        assert!(unwind.is_err());
        assert!(!reader.shared.intent.load(Ordering::SeqCst));
        drop(held);
        writer.offer(ObservationRef::Progress { done: 3, total: 3 });
        assert_eq!(reader.shared.capture().unwrap().high, 4);
        let before = reader.shared.budget.available_bytes();
        drop(writer);
        assert_eq!(reader.shared.budget.available_bytes(), before);
        let budget = reader.shared.budget.clone();
        drop(reader);
        assert!(budget.available_bytes() > before);
    }

    #[test]
    fn observation_ring_metadata_uses_copied_h_cut() {
        let (mut writer, reader, limits) = fixture(2);
        writer.begin(None);
        for i in 2..=8 {
            writer.offer(ObservationRef::Progress { done: i, total: 10 });
        }
        let page = reader
            .query_at(
                &ObservationsQuery {
                    session: reader.shared.session,
                    after: 0,
                    limit: 1,
                },
                &limits,
                &Job::default(),
                || {
                    writer.offer(ObservationRef::Progress { done: 9, total: 10 });
                    writer.offer(ObservationRef::Progress {
                        done: 10,
                        total: 10,
                    });
                },
            )
            .unwrap();
        let page: sc_view::observation::ObservationPage =
            serde_json::from_slice(&serde_json::to_vec(&page).unwrap()).unwrap();
        assert_eq!(
            (page.first_sequence, page.dropped_before, page.through),
            (9, 8, 8)
        );
        assert!(matches!(
            page.records[0].body,
            ObservationBody::Gap { first: 1, last: 8 }
        ));
    }

    #[test]
    fn observation_layout_boundaries_and_whole_code_loss() {
        let (writer, reader, mut limits) = fixture(1024);
        let fixed = fixed_bytes().unwrap();
        let slot = std::mem::size_of::<Option<Record>>();
        for bytes in [fixed - 1, fixed + slot - 1] {
            limits.transient_bytes = bytes as u64;
            let error = Telemetry::new(
                reader.shared.session,
                registry(),
                &limits,
                &reader.shared.budget,
            )
            .err()
            .unwrap();
            assert_eq!(error.kind, ErrorKind::ResourceExhausted);
            assert_eq!(
                error.message,
                "transient_bytes cannot hold fixed observation state and one record"
            );
        }
        limits.transient_bytes = (fixed + slot) as u64;
        limits.string_bytes = 6;
        let (mut tiny, r) = Telemetry::new(
            reader.shared.session,
            registry(),
            &limits,
            &reader.shared.budget,
        )
        .unwrap();
        assert_eq!(r.shared.capacity, 1);
        tiny.begin(Some("db.stats"));
        tiny.boundary(&Diagnostic::new(sc_api::diag::API0005, "secret"));
        let page = r
            .query(
                &ObservationsQuery {
                    session: r.shared.session,
                    after: 1,
                    limit: 1,
                },
                &limits,
                &Job::default(),
            )
            .unwrap();
        let value = serde_json::to_value(&page).unwrap();
        assert_eq!(value["records"][0]["body"]["kind"], "gap");
        assert_eq!(value["last_sequence"], 2);
        assert!(!serde_json::to_string(&page).unwrap().contains("API000"));
        limits.transient_bytes = (fixed + 4 * slot) as u64;
        limits.string_bytes = 8;
        let (mut safe, r) = Telemetry::new(
            reader.shared.session,
            registry(),
            &limits,
            &reader.shared.budget,
        )
        .unwrap();
        safe.begin(Some("db.stats"));
        safe.boundary(&Diagnostic::new(
            sc_api::diag::API0005,
            "secret original message",
        ));
        safe.boundary(&Diagnostic::new(
            sc_api::diag::Code::warning("ZZ0001"),
            "unknown secret",
        ));
        let page = r
            .query(
                &ObservationsQuery {
                    session: r.shared.session,
                    after: 1,
                    limit: 2,
                },
                &limits,
                &Job::default(),
            )
            .unwrap();
        let value = serde_json::to_value(page).unwrap();
        assert_eq!(value["records"][0]["body"]["diagnostic"]["code"], "API0005");
        assert_eq!(
            value["records"][0]["body"]["diagnostic"]["summary_truncated"],
            true
        );
        assert_eq!(value["records"][0]["step_truncated"], true);
        assert_eq!(
            value["records"][1]["body"]["diagnostic"]["summary"],
            serde_json::Value::Null
        );
        assert_eq!(
            value["records"][1]["body"]["diagnostic"]["summary_truncated"],
            false
        );
        eprintln!(
            "observation fixed={fixed} slot={slot} default_capacity={} retained={} job={}",
            reader.shared.capacity,
            fixed + slot * reader.shared.capacity,
            Job::retained_bytes().unwrap()
        );
        drop(writer);
    }

    #[test]
    fn observation_page_byte_limit_keeps_whole_records_and_cursor() {
        let (mut writer, reader, limits) = fixture(4);
        writer.begin(Some("db.stats"));
        for _ in 0..3 {
            writer.boundary(&Diagnostic::new(sc_api::diag::API0005, "secret original"));
        }
        let before = reader.shared.budget.available_bytes();
        let mut page = reader
            .query(
                &ObservationsQuery {
                    session: reader.shared.session,
                    after: 1,
                    limit: 3,
                },
                &limits,
                &Job::default(),
            )
            .unwrap();
        assert!(reader.shared.budget.available_bytes() < before);
        let cap = serde_json::to_vec(&page).unwrap().len() - 1;
        let mut shortened = false;
        loop {
            let mut bytes = vec![0; cap];
            let mut output = &mut bytes[..];
            if serde_json::to_writer(&mut output, &page).is_ok() {
                let used = cap - output.len();
                let decoded: sc_view::observation::ObservationPage =
                    serde_json::from_slice(&bytes[..used]).unwrap();
                assert!(shortened);
                assert_eq!(decoded.through, 3);
                assert_eq!(decoded.last_sequence, 4);
                assert!(decoded.more);
                assert_eq!(decoded.records.len(), 2);
                for record in decoded.records {
                    let ObservationBody::AcceptedDiagnostic { diagnostic, .. } = record.body else {
                        panic!("partial diagnostic body")
                    };
                    assert_eq!(diagnostic.code, "API0005");
                }
                break;
            }
            assert!(page.shorten());
            shortened = true;
        }
        while page.shorten() {}
        let size = serde_json::to_vec(&page).unwrap().len();
        let mut short = vec![0; size - 1];
        assert!(
            serde_json::to_writer(&mut short[..], &page)
                .unwrap_err()
                .is_io()
        );
        assert!(!page.shorten());
        assert_eq!(page.through, 2);
        drop(page);
        assert_eq!(reader.shared.budget.available_bytes(), before);
    }

    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "each counter mode follows prior attempt, no-step failure and real new-step finalization"
    )]
    fn observation_global_finish_never_reuses_prior_attempt_and_exhausted_run_still_finishes() {
        struct FinishFails;
        impl crate::sink::Sink for FinishFails {
            fn finish(&mut self) -> Result<(), Diagnostic> {
                Err(Diagnostic::new(sc_io::IO0002, "global sink finish"))
            }
        }
        for exhausted in [false, true] {
            use sc_api::command::Registry as _;
            let (writer, reader, limits) = fixture(32);
            if exhausted {
                acquired(&reader.shared.producer).unwrap().next_attempt = u64::MAX;
            }
            let build = crate::BuildId::from_parts("0.0.0", None, false);
            let reg = Arc::new(
                Registry::standard_with_extra(&build, |r| r.add(Box::new(Deterministic))).unwrap(),
            );
            let options = crate::prepare::RunOptions {
                from: None,
                to: None,
                set: vec![],
                hermetic: false,
                python: false,
                build: build.clone(),
                workers: sc_worker::Workers::default(),
            };
            let flow = crate::flow::Flow::parse(
                "[[step]]\npath='a'\ncommand='observe.deterministic'\n",
                "flow.toml",
                &reg,
            )
            .unwrap();
            let cancel = crate::session::CancelHandle::default();
            let mut session =
                crate::session::Session::new(Arc::clone(&reg), build, &options.workers)
                    .unwrap()
                    .with_cancel(cancel.clone());
            session.attach_observations(writer);
            assert!(session.run_flow(&flow, &options, &mut []).unwrap().ok);
            let before = reader.shared.capture().unwrap();
            assert_eq!(before.current.state, ObservedStepState::Ok);
            let prepared = crate::prepare::prepare(&reg, &flow, &options).unwrap();
            let error = session
                .run_prepared(
                    &flow,
                    &prepared,
                    &options,
                    Some(crate::store::Loaded {
                        db: sc_db::Db::new(),
                        facts: sc_api::fact::FactSet::new(),
                        notes: vec![],
                    }),
                    &mut [Box::new(FinishFails)],
                )
                .unwrap_err();
            assert_eq!(error.code(), crate::codes::START_ROOT);
            assert!(error.message.contains("has no input step"));
            let after = reader.shared.capture().unwrap();
            assert_eq!(
                after.high, before.high,
                "global validation incorrectly reused prior attempt"
            );
            assert_eq!(after.current.state, ObservedStepState::Ok);
            assert_eq!(after.current.attempt, before.current.attempt);
            if exhausted {
                cancel.request();
                let error = session
                    .run_flow(&flow, &options, &mut [Box::new(FinishFails)])
                    .unwrap_err();
                assert_eq!(error.code(), sc_io::IO0002);
                assert_eq!(error.message, "global sink finish");
                let failed = reader.shared.capture().unwrap();
                assert_eq!(failed.current.attempt, None);
                assert_eq!(failed.current.state, ObservedStepState::Failed);
                assert_eq!(
                    failed.current.progress,
                    ObservationProgress { done: 0, total: 10 }
                );
                assert_eq!(failed.stream, StreamState::Exhausted);
                assert_eq!(failed.high, 0);
            } else {
                let two=crate::flow::Flow::parse("[[step]]\npath='first'\ncommand='db.stats'\n[[step]]\npath='second'\ncommand='db.stats'\n","two.toml",&reg).unwrap();
                let error = session
                    .run_flow(&two, &options, &mut [Box::new(FinishFails)])
                    .unwrap_err();
                assert_eq!(error.code(), sc_io::IO0002);
                let page = reader
                    .query(
                        &ObservationsQuery {
                            session: reader.shared.session,
                            after: before.high,
                            limit: 32,
                        },
                        &limits,
                        &Job::default(),
                    )
                    .unwrap();
                let page: sc_view::observation::ObservationPage =
                    serde_json::from_slice(&serde_json::to_vec(&page).unwrap()).unwrap();
                for attempt in [2, 3] {
                    let states = page
                        .records
                        .iter()
                        .filter(|r| {
                            r.attempt == Some(attempt)
                                && matches!(
                                    r.body,
                                    ObservationBody::StepState {
                                        state: ObservedStepState::Ok,
                                        ..
                                    }
                                )
                        })
                        .collect::<Vec<_>>();
                    assert_eq!(states.len(), 1);
                    let progress = page
                        .records
                        .iter()
                        .filter(|r| {
                            r.attempt == Some(attempt)
                                && matches!(r.body, ObservationBody::Progress { .. })
                        })
                        .collect::<Vec<_>>();
                    assert_eq!(progress.len(), 2);
                }
                let end_first = page
                    .records
                    .iter()
                    .find(|r| {
                        r.attempt == Some(2)
                            && matches!(
                                r.body,
                                ObservationBody::StepState {
                                    state: ObservedStepState::Ok,
                                    ..
                                }
                            )
                    })
                    .unwrap()
                    .sequence;
                let begin_second = page
                    .records
                    .iter()
                    .find(|r| r.attempt == Some(3))
                    .unwrap()
                    .sequence;
                assert!(end_first < begin_second);
                let receipt=page.records.iter().find(|r|r.attempt==Some(3) && matches!(&r.body,ObservationBody::AcceptedDiagnostic {diagnostic,..} if diagnostic.code=="IO0002")).unwrap().sequence;
                let last = &page.records[page.records.len() - 2..];
                assert!(last[0].sequence > receipt);
                assert!(matches!(
                    last[0].body,
                    ObservationBody::Progress { done: 0, total: 0 }
                ));
                assert!(matches!(
                    last[1].body,
                    ObservationBody::StepState {
                        state: ObservedStepState::Ok,
                        ..
                    }
                ));
            }
        }
    }

    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "one Session fixture follows actual save, rollback and pre-root scratch failure receipts"
    )]
    fn observation_ordinary_save_and_early_scratch_boundaries_are_final_only() {
        use sc_api::command::Registry as _;
        struct SaveFails;
        impl crate::store::StepStore for SaveFails {
            fn save(
                &mut self,
                _: &crate::flow::StepPath,
                _: sc_db::checkpoint::CheckpointHash,
                _: sc_api::fact::FactSet,
                _: &sc_db::Db,
            ) -> Result<(), Diagnostic> {
                Err(Diagnostic::new(
                    sc_io::IO0002,
                    "deliberate save failure /secret/path",
                ))
            }
            fn load(
                &self,
                _: &crate::flow::StepPath,
                _: sc_db::checkpoint::CheckpointHash,
            ) -> Result<crate::store::Loaded, Diagnostic> {
                Err(Diagnostic::new(
                    crate::codes::STORE_MISSING,
                    "deliberate load failure",
                ))
            }
        }
        struct Capture(Arc<Mutex<Vec<sc_api::event::Event>>>);
        impl crate::sink::Sink for Capture {
            fn events(&mut self, events: &[sc_api::event::Event]) -> Result<(), Diagnostic> {
                self.0.lock().unwrap().extend_from_slice(events);
                Ok(())
            }
        }
        for early in [false, true] {
            let (writer, reader, limits) = fixture(32);
            let build = crate::BuildId::from_parts("0.0.0", None, false);
            let reg = Arc::new(
                Registry::standard_with_extra(&build, |r| r.add(Box::new(Deterministic))).unwrap(),
            );
            let options = crate::prepare::RunOptions {
                from: None,
                to: None,
                set: vec![],
                hermetic: false,
                python: false,
                build: build.clone(),
                workers: sc_worker::Workers::default(),
            };
            let mut session =
                crate::session::Session::new(Arc::clone(&reg), build, &options.workers).unwrap();
            let directory = tempfile::tempdir().unwrap();
            if early {
                let file = directory.path().join("not_a_directory");
                std::fs::write(&file, b"owned fixture").unwrap();
                session = session.with_work_dir(file);
            } else {
                session.replace_store(Box::new(SaveFails)).unwrap();
            }
            session.attach_observations(writer);
            let flow = crate::flow::Flow::parse(
                "[[step]]\npath='a'\ncommand='observe.deterministic'\n",
                "flow.toml",
                &reg,
            )
            .unwrap();
            let events = Arc::new(Mutex::new(Vec::new()));
            let report = session
                .run_flow(
                    &flow,
                    &options,
                    &mut [Box::new(Capture(Arc::clone(&events)))],
                )
                .unwrap();
            assert!(!report.ok);
            assert_eq!(report.outputs, []);
            assert_eq!(session.db().snapshot().design.modules.len(), 0);
            let events = events.lock().unwrap();
            let diagnostic = events
                .iter()
                .find_map(|event| match &event.body {
                    sc_api::event::EventBody::Diagnostic { diagnostic, .. }
                        if diagnostic.code() == sc_io::IO0002 =>
                    {
                        Some(diagnostic)
                    }
                    _ => None,
                })
                .unwrap();
            assert!(diagnostic.message.contains(if early {
                "scratch folder"
            } else {
                "deliberate save failure /secret/path"
            }));
            let page = reader
                .query(
                    &ObservationsQuery {
                        session: reader.shared.session,
                        after: 0,
                        limit: 32,
                    },
                    &limits,
                    &Job::default(),
                )
                .unwrap();
            let text = serde_json::to_string(&page).unwrap();
            assert!(!text.contains("/secret/path"));
            let page: sc_view::observation::ObservationPage = serde_json::from_str(&text).unwrap();
            assert_eq!(page.current.state, ObservedStepState::Failed);
            assert_eq!(
                page.current.progress,
                if early {
                    ObservationProgress { done: 0, total: 0 }
                } else {
                    ObservationProgress { done: 3, total: 10 }
                }
            );
            let receipt = page
                .records
                .iter()
                .filter_map(|r| match &r.body {
                    ObservationBody::AcceptedDiagnostic { diagnostic, .. }
                        if diagnostic.code == "IO0002" =>
                    {
                        Some(diagnostic)
                    }
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(receipt.len(), 1);
            assert_eq!(receipt[0].id.origin, DiagnosticOrigin::Boundary);
            assert_eq!(receipt[0].id.seq, 0);
            assert_eq!(receipt[0].declared_severity, Severity::Error);
            assert!(!page.records.iter().any(|r|matches!(&r.body,ObservationBody::DiagnosticPreview {diagnostic} if diagnostic.code=="IO0002")));
        }
    }

    #[test]
    fn observation_retained_layout_and_allocation_free_offers() {
        let (_, reader, limits) = fixture(1024);
        let budget = reader.shared.budget.clone();
        let registry = registry();
        let before = budget.available_bytes();
        let (charged, measurement) = sc_alloc_probe::measure_peak(|| {
            let (mut writer, retained) = Telemetry::new(
                reader.shared.session,
                Arc::clone(&registry),
                &limits,
                &budget,
            )
            .unwrap();
            let job = Job::default();
            writer.begin(Some("db.stats"));
            writer.attach_root(&job);
            drop(job);
            let a = acquired(&retained.shared.cells[0]).unwrap();
            let second = Job::default();
            writer.attach_root(&second);
            drop(second);
            drop(a);
            let b = acquired(&retained.shared.cells[1]).unwrap();
            let third = Job::default();
            writer.attach_root(&third);
            drop(third);
            drop(b);
            let charged = before - budget.available_bytes();
            let during = budget.available_bytes();
            drop(writer);
            assert_eq!(budget.available_bytes(), during);
            drop(retained);
            assert_eq!(budget.available_bytes(), before);
            charged
        });
        assert!(measurement.valid, "{measurement:?}");
        assert!(
            measurement.peak_bytes <= charged,
            "measured={measurement:?}, charged={charged}"
        );
        let (mut writer, retained) =
            Telemetry::new(reader.shared.session, registry, &limits, &budget).unwrap();
        writer.begin(Some("db.stats"));
        let diagnostic = Diagnostic::new(sc_api::diag::API0005, "x");
        let ((), relay) = sc_alloc_probe::measure_peak(|| {
            for done in 0..100 {
                writer.offer(ObservationRef::Progress { done, total: 100 });
                writer.boundary(&diagnostic);
            }
        });
        assert!(relay.valid, "{relay:?}");
        assert_eq!((relay.peak_bytes, relay.live_bytes), (0, 0));
        let during = budget.available_bytes();
        drop(writer);
        assert_eq!(budget.available_bytes(), during);
        drop(retained);
        assert_eq!(budget.available_bytes(), before);
        eprintln!(
            "observation retained charged={charged} measurement={measurement:?} relay={relay:?}"
        );
    }

    #[test]
    fn observation_exact_gap_pages_and_counter_exhaustion() {
        let (mut writer, reader, limits) = fixture(5);
        writer.begin(None);
        for done in 2..=5 {
            writer.offer(ObservationRef::Progress { done, total: 5 });
        }
        {
            let mut ring = acquired(&reader.shared.ring).unwrap();
            let two = ring.slots[1].take();
            let four = ring.slots[3].take();
            for slot in &mut ring.slots {
                *slot = None;
            }
            ring.slots[0] = two;
            ring.slots[1] = four;
            ring.head = 0;
            ring.len = 2;
        }
        let page = |after, limit| {
            let owner = reader
                .query(
                    &ObservationsQuery {
                        session: reader.shared.session,
                        after,
                        limit,
                    },
                    &limits,
                    &Job::default(),
                )
                .unwrap();
            serde_json::from_slice::<sc_view::observation::ObservationPage>(
                &serde_json::to_vec(&owner).unwrap(),
            )
            .unwrap()
        };
        let first = page(0, 1);
        assert_eq!((first.through, first.more), (1, true));
        assert!(matches!(
            first.records[0].body,
            ObservationBody::Gap { first: 1, last: 1 }
        ));
        let middle = page(1, 2);
        assert_eq!((middle.through, middle.more), (3, true));
        assert_eq!(middle.records[0].sequence, 2);
        assert!(matches!(
            middle.records[1].body,
            ObservationBody::Gap { first: 3, last: 3 }
        ));
        let final_page = page(3, 2);
        assert_eq!((final_page.through, final_page.more), (5, false));
        assert_eq!(final_page.records[0].sequence, 4);
        assert!(matches!(
            final_page.records[1].body,
            ObservationBody::Gap { first: 5, last: 5 }
        ));
        acquired(&reader.shared.producer).unwrap().summary.high = u64::MAX - 2;
        writer.offer(ObservationRef::Progress { done: 6, total: 8 });
        writer.offer(ObservationRef::Progress { done: 7, total: 8 });
        let final_summary = reader.shared.capture().unwrap();
        assert_eq!(
            (final_summary.high, final_summary.stream),
            (u64::MAX - 1, StreamState::Exhausted)
        );
        writer.finish(ObservedStepState::Ok);
        assert_eq!(
            reader.shared.capture().unwrap().current.state,
            ObservedStepState::Ok
        );
        acquired(&reader.shared.producer).unwrap().next_attempt = u64::MAX;
        writer.begin(None);
        assert_eq!(reader.shared.capture().unwrap().current.attempt, None);
        let (mut writer, reader, _) = fixture(2);
        writer.begin(None);
        acquired(&reader.shared.producer).unwrap().boundary = u32::MAX;
        writer.boundary(&Diagnostic::new(sc_api::diag::API0005, "secret"));
        assert_eq!(
            reader.shared.capture().unwrap().stream,
            StreamState::Exhausted
        );
        assert_eq!(reader.shared.capture().unwrap().high, 1);
    }
}
