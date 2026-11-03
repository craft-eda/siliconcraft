//! Bounded session observations, independent of displayed geometry.
#![allow(
    clippy::disallowed_methods,
    reason = "observation pacing uses a monotonic runtime clock"
)]
use sc_api::diag::Severity;
use sc_view::{
    RequestId, SessionId, ViewKey,
    client::{CallerBuffer, CallerCredit, Client, ClientError, ViewReply},
    error::ErrorKind,
    limits::Limits,
    observation::{
        CurrentObservation, DiagnosticDisposition, DiagnosticId, ObservationBody, ObservationPage,
        ObservationProgress, ObservationsQuery, ObservedStepState, RawObservationPage,
        SafeDiagnostic, StreamState,
    },
    request::Request,
    response::{PublicationStatus, Readiness, SessionStatus},
};
use std::{
    alloc::Layout,
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};

static OWNER: AtomicU64 = AtomicU64::new(1);
pub(crate) const UNAVAILABLE: &str =
    "Activity and diagnostic observations unavailable for this session.";
pub(crate) const DETAILS_UNAVAILABLE: &str =
    "Observation details unavailable (-32004). The last received state is retained.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Receipt {
    Pending,
    Awaiting,
    Lost,
    Ended,
    Disconnected,
    Stopped,
}
impl Receipt {
    pub(crate) fn text(self) -> &'static str {
        match self {
            Self::Pending => "Preview · final receipt pending",
            Self::Awaiting => "Final receipt awaiting retained history",
            Self::Lost => "Policy finality unavailable across lost history",
            Self::Ended => "Policy finality unavailable: observation delivery ended",
            Self::Disconnected => "Policy finality unavailable: disconnected",
            Self::Stopped => "Policy finality unavailable: observation delivery stopped",
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Finality {
    Preview(Receipt),
    Final(DiagnosticDisposition, Option<Severity>),
}
#[derive(Clone, Copy)]
pub(crate) enum Kind {
    Diagnostic {
        session: SessionId,
        id: DiagnosticId,
        code: [u8; 8],
        code_len: u8,
        declared: Severity,
        finality: Finality,
    },
    Gap {
        first: u64,
        last: u64,
    },
}
#[derive(Clone, Copy)]
pub(crate) struct Row {
    pub first_seen: u64,
    pub last_receipt: u64,
    pub kind: Kind,
    step_len: usize,
    summary_len: Option<usize>,
    pub step_truncated: bool,
    pub summary_truncated: bool,
}
impl Row {
    #[cfg(test)]
    fn receipt(&self) -> Option<Receipt> {
        if let Kind::Diagnostic {
            finality: Finality::Preview(receipt),
            ..
        } = self.kind
        {
            Some(receipt)
        } else {
            None
        }
    }
    #[cfg(test)]
    fn final_disposition(&self) -> Option<(DiagnosticDisposition, Option<Severity>)> {
        if let Kind::Diagnostic {
            finality: Finality::Final(disposition, severity),
            ..
        } = self.kind
        {
            Some((disposition, severity))
        } else {
            None
        }
    }
    #[cfg(test)]
    fn finality_text(&self) -> &'static str {
        self.receipt().map_or("Policy final", Receipt::text)
    }
    #[cfg(test)]
    fn diagnostic_id(&self) -> Option<(SessionId, DiagnosticId)> {
        if let Kind::Diagnostic { session, id, .. } = self.kind {
            Some((session, id))
        } else {
            None
        }
    }
    #[cfg(test)]
    fn gap(&self) -> Option<(u64, u64)> {
        if let Kind::Gap { first, last } = self.kind {
            Some((first, last))
        } else {
            None
        }
    }
}
#[derive(Clone)]
pub(crate) struct Summary {
    pub attempt: Option<u64>,
    step_len: Option<usize>,
    pub step_truncated: bool,
    pub state: ObservedStepState,
    pub progress: ObservationProgress,
    pub key: Option<ViewKey>,
    pub readiness: Readiness,
    pub publication: PublicationStatus,
}
pub(crate) struct Bank {
    pub rows: Vec<Row>,
    text: CallerBuffer,
    pub current: Option<Summary>,
    pub stream: StreamState,
    pub omitted: u64,
    string: usize,
    capacity: usize,
    _rows_credit: CallerCredit,
}
fn capacity(limits: &Limits) -> Option<(usize, usize, usize)> {
    let string = usize::try_from(limits.string_bytes).ok()?;
    if !(1..=4096).contains(&string) {
        return None;
    }
    let row = Layout::new::<Row>()
        .size()
        .checked_add(2_usize.checked_mul(string)?)?;
    let bytes = usize::try_from(limits.transient_bytes).ok()?;
    let capacity = bytes
        .checked_sub(2_usize.checked_mul(string)?)?
        .checked_div(2_usize.checked_mul(row)?)?
        .min(usize::try_from(limits.transient_entries).ok()?);
    if capacity == 0 {
        return None;
    }
    let text = capacity
        .checked_mul(2_usize.checked_mul(string)?)?
        .checked_add(string)?;
    Layout::array::<Row>(capacity).ok()?;
    Layout::array::<u8>(text).ok()?;
    Some((capacity, string, text))
}
impl Bank {
    fn new(client: &Client, capacity: usize, string: usize, text: usize) -> Option<Self> {
        let row_bytes = Layout::array::<Row>(capacity).ok()?.size();
        let credit = client
            .reserve_caller_bytes(u64::try_from(row_bytes).ok()?)
            .ok()?;
        let mut rows = Vec::new();
        rows.try_reserve_exact(capacity).ok()?;
        if rows.capacity() != capacity {
            return None;
        }
        let text = client.reserve_caller_buffer(text).ok()?;
        Some(Self {
            rows,
            text,
            current: None,
            stream: StreamState::Live,
            omitted: 0,
            string,
            capacity,
            _rows_credit: credit,
        })
    }
    fn copy_from(&mut self, source: &Self) {
        self.rows.clear();
        self.rows.extend_from_slice(&source.rows);
        self.text
            .as_mut_slice()
            .copy_from_slice(source.text.as_slice());
        self.current.clone_from(&source.current);
        self.stream = source.stream;
        self.omitted = source.omitted;
    }
    fn text(&self, start: usize, len: usize) -> &str {
        std::str::from_utf8(&self.text.as_slice()[start..start + len]).unwrap_or("")
    }
    pub(crate) fn current_step(&self) -> Option<&str> {
        self.current
            .as_ref()?
            .step_len
            .map(|len| self.text(self.capacity * 2 * self.string, len))
    }
    pub(crate) fn step(&self, index: usize) -> &str {
        self.text(index * 2 * self.string, self.rows[index].step_len)
    }
    pub(crate) fn summary(&self, index: usize) -> Option<&str> {
        self.rows[index]
            .summary_len
            .map(|len| self.text(index * 2 * self.string + self.string, len))
    }
    fn put(&mut self, start: usize, text: &str) -> bool {
        if text.len() > self.string {
            return false;
        }
        self.text.as_mut_slice()[start..start + text.len()].copy_from_slice(text.as_bytes());
        true
    }
    fn current(&mut self, current: &CurrentObservation) -> bool {
        if let Some(step) = &current.step
            && !self.put(self.capacity * 2 * self.string, step)
        {
            return false;
        }
        self.current = Some(Summary {
            attempt: current.attempt,
            step_len: current.step.as_ref().map(String::len),
            step_truncated: current.step_truncated,
            state: current.state,
            progress: current.progress,
            key: current.key,
            readiness: current.readiness,
            publication: current.publication,
        });
        true
    }
    fn mark(&mut self, receipt: Receipt) {
        for row in &mut self.rows {
            if let Kind::Diagnostic {
                finality: Finality::Preview(current),
                ..
            } = &mut row.kind
            {
                *current = receipt;
            }
        }
    }
    fn append(&mut self, row: Row) -> usize {
        if self.rows.len() == self.capacity {
            self.rows.remove(0);
            self.text
                .as_mut_slice()
                .copy_within(2 * self.string..self.capacity * 2 * self.string, 0);
            self.omitted = self.omitted.saturating_add(1);
        }
        let index = self.rows.len();
        self.rows.push(row);
        index
    }
    fn diagnostic(
        &mut self,
        session: SessionId,
        record: &sc_view::observation::Observation,
        diagnostic: &SafeDiagnostic,
        finality: Finality,
    ) -> bool {
        if diagnostic.code.len() > 8
            || !diagnostic.code.is_ascii()
            || diagnostic
                .summary
                .as_ref()
                .is_some_and(|summary| summary.len() > self.string)
            || record.step.len() > self.string
        {
            return false;
        }
        let mut code = [0; 8];
        code[..diagnostic.code.len()].copy_from_slice(diagnostic.code.as_bytes());
        let previous=self.rows.iter().position(|row|matches!(row.kind,Kind::Diagnostic{session:old,id,..} if old==session && id==diagnostic.id));
        let mut row = Row {
            first_seen: record.sequence,
            last_receipt: record.sequence,
            kind: Kind::Diagnostic {
                session,
                id: diagnostic.id,
                code,
                code_len: u8::try_from(diagnostic.code.len()).unwrap_or(8),
                declared: diagnostic.declared_severity,
                finality,
            },
            step_len: record.step.len(),
            summary_len: diagnostic.summary.as_ref().map(String::len),
            step_truncated: record.step_truncated,
            summary_truncated: diagnostic.summary_truncated,
        };
        let index = if let Some(index) = previous {
            row.first_seen = self.rows[index].first_seen;
            // Only an actual final resolves receipt availability. Another
            // preview cannot erase a known final, lost history or delivery end.
            if matches!(finality, Finality::Preview(_))
                && let Kind::Diagnostic { finality: old, .. } = self.rows[index].kind
                && let Kind::Diagnostic { finality, .. } = &mut row.kind
            {
                *finality = old;
            }
            self.rows[index] = row;
            index
        } else {
            self.append(row)
        };
        self.put(index * 2 * self.string, &record.step)
            && diagnostic
                .summary
                .as_ref()
                .is_none_or(|summary| self.put(index * 2 * self.string + self.string, summary))
    }
    fn project(&mut self, page: &ObservationPage) -> bool {
        if !self.current(&page.current) {
            return false;
        }
        for record in &page.records {
            match &record.body {
                ObservationBody::DiagnosticPreview { diagnostic } => {
                    if !self.diagnostic(
                        page.session,
                        record,
                        diagnostic,
                        Finality::Preview(Receipt::Pending),
                    ) {
                        return false;
                    }
                }
                ObservationBody::AcceptedDiagnostic {
                    diagnostic,
                    disposition,
                    final_severity,
                } => {
                    if !self.diagnostic(
                        page.session,
                        record,
                        diagnostic,
                        Finality::Final(*disposition, *final_severity),
                    ) {
                        return false;
                    }
                }
                ObservationBody::Gap { first, last } => {
                    self.mark(Receipt::Lost);
                    self.append(Row {
                        first_seen: record.sequence,
                        last_receipt: record.sequence,
                        kind: Kind::Gap {
                            first: *first,
                            last: *last,
                        },
                        step_len: 0,
                        summary_len: None,
                        step_truncated: false,
                        summary_truncated: false,
                    });
                }
                ObservationBody::Progress { .. } | ObservationBody::StepState { .. } => {}
            }
        }
        self.stream = page.stream_state;
        if page.stream_state != StreamState::Live {
            if !page.more && page.through == page.last_sequence {
                self.mark(Receipt::Ended);
            } else {
                for row in &mut self.rows {
                    if let Kind::Diagnostic {
                        finality: Finality::Preview(receipt @ Receipt::Pending),
                        ..
                    } = &mut row.kind
                    {
                        *receipt = Receipt::Awaiting;
                    }
                }
            }
        }
        true
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Pending {
    pub request: RequestId,
    pub query: ObservationsQuery,
    owner: u64,
}
pub(crate) enum Issue {
    None,
    Fixed(&'static str),
    Error(ClientError),
}
pub(crate) struct Events {
    banks: [Bank; 2],
    active: usize,
    #[cfg(test)]
    pub capacity: usize,
    session: SessionId,
    owner: u64,
    pending: Option<Pending>,
    pub after: u64,
    next: Instant,
    cadence: Duration,
    limit: u32,
    pub issue: Issue,
    stopped: bool,
    #[cfg(test)]
    decode_calls: usize,
    #[cfg(test)]
    credit_held: bool,
    #[cfg(test)]
    decoded_released: bool,
}
impl Events {
    fn new(client: &Client, session: SessionId, now: Instant) -> Option<Self> {
        let limits = client.negotiated_limits().ok()?;
        let (capacity, string, text) = capacity(limits)?;
        let limit = u32::try_from(
            limits
                .page_client_request
                .min(limits.page_server_max)
                .min(u64::try_from(capacity).ok()?),
        )
        .ok()?;
        if limit == 0 {
            return None;
        }
        let owner = OWNER
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .ok()?;
        let a = Bank::new(client, capacity, string, text)?;
        let b = Bank::new(client, capacity, string, text)?;
        Some(Self {
            banks: [a, b],
            active: 0,
            session,
            owner,
            pending: None,
            after: 0,
            next: now,
            cadence: Duration::from_millis(limits.refresh_ms),
            limit,
            issue: Issue::None,
            stopped: false,
            #[cfg(test)]
            capacity,
            #[cfg(test)]
            decode_calls: 0,
            #[cfg(test)]
            credit_held: false,
            #[cfg(test)]
            decoded_released: false,
        })
    }
    pub(crate) fn bank(&self) -> &Bank {
        &self.banks[self.active]
    }
    fn bank_mut(&mut self) -> &mut Bank {
        &mut self.banks[self.active]
    }
    #[cfg(test)]
    fn consume(
        &mut self,
        client: &Client,
        raw: &RawObservationPage,
        query: ObservationsQuery,
    ) -> bool {
        self.consume_with_request(client, raw, query, None)
    }
    fn consume_with_request(
        &mut self,
        client: &Client,
        raw: &RawObservationPage,
        query: ObservationsQuery,
        request: Option<RequestId>,
    ) -> bool {
        let Some(bytes) = decode_credit(raw.raw().len(), query.limit as usize, self.bank().string)
            .and_then(|bytes| u64::try_from(bytes).ok())
        else {
            return false;
        };
        #[cfg(test)]
        let before = client.retained_bytes();
        let credit = if client.foreground_pool_configured() {
            if !request.is_some_and(|id| client.foreground_scratch_covers(id, bytes)) {
                return false;
            }
            None
        } else {
            let Ok(credit) = client.reserve_caller_bytes(bytes) else {
                return false;
            };
            Some(credit)
        };
        #[cfg(test)]
        {
            self.decode_calls += 1;
        }
        let decoded = raw.decode();
        #[cfg(test)]
        {
            self.credit_held = (client.retained_bytes() >= before + bytes
                || request.is_some_and(|id| client.foreground_scratch_covers(id, bytes)))
                && sc_alloc_probe::current_live_bytes().is_some_and(|live| live > 0);
        }
        let result = match &decoded {
            Ok(page)
                if page.session == self.session
                    && query.session == self.session
                    && page.after == query.after
                    && page.after == self.after
                    && page.records.len() <= query.limit as usize =>
            {
                let (active, inactive) = self.banks.split_at_mut(1);
                let (source, target) = if self.active == 0 {
                    (&active[0], &mut inactive[0])
                } else {
                    (&inactive[0], &mut active[0])
                };
                target.copy_from(source);
                if target.project(page) {
                    Some(page.through)
                } else {
                    None
                }
            }
            _ => None,
        };
        // No page, error, String, Content or record array survives its credit.
        drop(decoded);
        #[cfg(test)]
        {
            self.decoded_released = sc_alloc_probe::current_live_bytes() == Some(0);
        }
        drop(credit);
        if let Some(through) = result {
            self.active = 1 - self.active;
            self.after = through;
            true
        } else {
            false
        }
    }
    fn response(
        &mut self,
        client: &Client,
        request: RequestId,
        reply: Result<ViewReply, ClientError>,
    ) {
        let Some(pending) = self
            .pending
            .filter(|pending| pending.request == request && pending.owner == self.owner)
        else {
            return;
        };
        self.pending = None;
        match reply {
            Ok(ViewReply::Observations(raw)) => {
                if self.consume_with_request(client, &raw, pending.query, Some(request)) {
                    self.issue = Issue::None;
                } else {
                    self.issue = Issue::Fixed(DETAILS_UNAVAILABLE);
                }
            }
            Ok(_) => {
                self.stopped = true;
                self.bank_mut().mark(Receipt::Stopped);
                self.issue = Issue::Fixed(
                    "Observation delivery stopped: unexpected response. Reopen the session.",
                );
            }
            Err(error) => {
                if matches!(
                    error.kind,
                    ErrorKind::InvalidRequest | ErrorKind::InvalidParams
                ) {
                    self.stopped = true;
                    self.bank_mut().mark(Receipt::Stopped);
                }
                self.issue = Issue::Error(error);
            }
        }
    }
    fn drive(&mut self, client: &mut Client, now: Instant) {
        if self.stopped || self.pending.is_some() || now < self.next {
            return;
        }
        let Some(next) = now.checked_add(self.cadence) else {
            self.stopped = true;
            self.issue = Issue::Fixed(
                "Observation delivery stopped: clock range unavailable. Reopen the session.",
            );
            return;
        };
        self.next = next;
        let query = ObservationsQuery {
            session: self.session,
            after: self.after,
            limit: self.limit,
        };
        let request = Request::ObservationsQuery(query);
        let result = if client.foreground_pool_configured() {
            let scratch = client.negotiated_limits().ok().and_then(max_decode_credit);
            scratch.map_or_else(
                || {
                    Err(sc_view::error::ViewError::new(
                        ErrorKind::ResourceExhausted,
                        "observation scratch allowance overflow",
                    ))
                },
                |bytes| client.submit_foreground(None, &request, bytes),
            )
        } else {
            client.submit(&request)
        };
        match result {
            Ok(request) => {
                self.pending = Some(Pending {
                    request,
                    query,
                    owner: self.owner,
                });
            }
            Err(error) => {
                self.issue = Issue::Fixed(if error.kind == ErrorKind::ResourceExhausted {
                    DETAILS_UNAVAILABLE
                } else {
                    "Observations delayed. The last received state is retained."
                });
            }
        }
    }
    fn disconnected(&mut self) {
        self.pending = None;
        self.stopped = true;
        self.bank_mut().mark(Receipt::Disconnected);
        self.issue = Issue::Fixed("Observations stale: disconnected. Reopen the session.");
    }
    pub(crate) fn delivery_stopped(&self) -> bool {
        self.stopped
    }
}
#[allow(
    clippy::large_enum_variant,
    reason = "the single inline session owner avoids another heap allocation and its separate credit"
)]
pub(crate) enum Attachment {
    Initializing,
    Unavailable,
    Refused,
    Ready(Events),
}
impl Attachment {
    pub(crate) fn attach(&mut self, client: &Client, status: SessionStatus, now: Instant) {
        if !matches!(self, Self::Initializing) {
            return;
        }
        *self = if status.capabilities.observations {
            Events::new(client, status.session, now).map_or(Self::Refused, Self::Ready)
        } else {
            Self::Unavailable
        };
    }
    #[cfg(test)]
    pub(crate) fn ready(&self) -> bool {
        matches!(self,Self::Ready(events) if events.bank().current.is_some())
    }
    pub(crate) fn owns(&self, request: RequestId) -> bool {
        self.pending()
            .is_some_and(|pending| pending.request == request)
    }
    pub(crate) fn pending(&self) -> Option<Pending> {
        if let Self::Ready(events) = self {
            events.pending
        } else {
            None
        }
    }
    #[cfg(test)]
    pub(crate) fn after(&self) -> u64 {
        if let Self::Ready(events) = self {
            events.after
        } else {
            0
        }
    }
    pub(crate) fn drive(&mut self, client: &mut Client, now: Instant) {
        if let Self::Ready(events) = self {
            events.drive(client, now);
        }
    }
    pub(crate) fn next_deadline(&self) -> Option<Instant> {
        match self {
            Self::Ready(events) if !events.stopped && events.pending.is_none() => Some(events.next),
            _ => None,
        }
    }
    pub(crate) fn response(
        &mut self,
        client: &Client,
        request: RequestId,
        reply: Result<ViewReply, ClientError>,
    ) {
        if let Self::Ready(events) = self {
            events.response(client, request, reply);
        }
    }
    pub(crate) fn disconnected(&mut self) {
        if let Self::Ready(events) = self {
            events.disconnected();
        }
    }
}
// serde 1.0.229 Content on the pinned aarch64 target. A test checks the actual
// private dependency type; product code does not import that private API.
const CONTENT_BYTES: usize = 32;
// serde_json 1.0.154 Error::io creates one ErrorImpl Box. The isolated
// raw-os-error witness has no nested heap and measures its requested layout.
const ERROR_BOX_BYTES: usize = 40;

fn growth(bytes: usize) -> Option<usize> {
    Some(bytes.checked_add(4)?.checked_mul(2)?.max(8))
}
fn decode_credit(payload: usize, limit: usize, string: usize) -> Option<usize> {
    if !(1..=4096).contains(&string) {
        return None;
    }
    let record = std::mem::size_of::<sc_view::observation::Observation>();
    let minimum = if record == 1 {
        8
    } else if record <= 1024 {
        4
    } else {
        1
    };
    let capacity = limit.max(minimum).checked_next_power_of_two()?;
    let records = if limit == 0 {
        0
    } else if limit <= minimum {
        capacity.checked_mul(record)?
    } else {
        capacity.checked_add(capacity / 2)?.checked_mul(record)?
    };
    let text = string
        .checked_add(limit.checked_mul(string.checked_mul(2)?.checked_add(8)?)?)?
        .checked_add(166)?
        .min(payload);
    // The broader P-based error certificate is intentional. All input text,
    // including an unexpected token, fits P. Rust Debug escapes use at most ten
    // bytes per source character. The closed schema's largest expected-name
    // list is PublicationStatus (10 names, 121 bytes); two lists, punctuation
    // and wrappers fit 418. Both formatting/rebox overlaps remain admitted.
    let error = growth(payload.checked_mul(10)?.checked_add(418)?)?
        .checked_mul(2)?
        .checked_add(2 * ERROR_BOX_BYTES)?;
    records
        .checked_add(text)?
        .checked_add(40 * CONTENT_BYTES)?
        .checked_add(growth(string.max(32))?.checked_mul(2)?)?
        .checked_add(error)
}

pub(crate) fn max_decode_credit(limits: &Limits) -> Option<u64> {
    let (capacity, string, _) = capacity(limits)?;
    let limit = usize::try_from(limits.page_client_request.min(limits.page_server_max))
        .ok()?
        .min(capacity);
    u64::try_from(decode_credit(
        usize::try_from(limits.json_bytes).ok()?,
        limit,
        string,
    )?)
    .ok()
}

#[cfg(test)]
pub(crate) mod semantics;
#[cfg(test)]
mod tests;
