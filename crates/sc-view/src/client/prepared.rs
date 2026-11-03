//! Sealed, single-use command encoding on caller workers, using the client ledger.
use super::{Client, Command, DisplayRequest, Pending, RequestScope, decode, worker};
use crate::{
    RequestId, Validate, ViewKey,
    cache::{Budget, Credit, Stamp},
    error::{ErrorKind, ViewError},
    frame::{FrameHeader, FrameKind, HEADER_BYTES},
    limits::Limits,
    request::CommandRequest,
};
use std::{
    io::{self, Write},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

/// Admitted declared caller backing. Temporary parser heaps are caller-owned.
#[derive(Debug)]
pub struct CallerCredit {
    _credit: Credit,
    budget: Arc<Budget>,
}
/// Fixed initialized completion backing, admitted before allocation.
#[derive(Debug)]
pub struct CallerBuffer {
    backing: Box<[u8]>,
    credit: CallerCredit,
}
impl CallerBuffer {
    #[must_use]
    pub fn as_slice(&self) -> &[u8] {
        &self.backing
    }
    pub fn as_mut_slice(&mut self) -> &mut [u8] {
        &mut self.backing
    }
    #[must_use]
    pub fn capacity(&self) -> usize {
        self.backing.len()
    }
}
/// An original displayed binding and the caller's existing completion storage.
#[derive(Debug)]
pub struct CommandPreparation {
    buffer: CallerBuffer,
    view: DisplayRequest,
    limits: Limits,
}
/// Immutable typed command fields. Only consuming validated encoding creates it.
#[derive(Debug)]
pub struct PreparedCommand {
    preparation: CommandPreparation,
    len: usize,
}
fn exhausted(message: &str) -> ViewError {
    ViewError::new(ErrorKind::ResourceExhausted, message)
}
#[derive(Default)]
struct Counter {
    len: usize,
    max: usize,
}
impl Write for Counter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.len = self
            .len
            .checked_add(bytes.len())
            .filter(|len| *len <= self.max)
            .ok_or_else(|| io::Error::other("prepared command exceeds limits"))?;
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
fn envelope_bytes(id: RequestId, fields: usize) -> Result<usize, ViewError> {
    let mut counter = Counter {
        len: fields,
        max: usize::MAX,
    };
    worker::write_command_envelope(&mut counter, id, |_| Ok(()))
        .map_err(|_| exhausted("prepared command envelope exceeds limits"))?;
    Ok(counter.len)
}
fn header(id: RequestId, fields: usize, limits: &Limits) -> Result<[u8; HEADER_BYTES], ViewError> {
    FrameHeader {
        kind: FrameKind::Json,
        request_id: id.0,
        payload_bytes: envelope_bytes(id, fields)?,
    }
    .encode(limits)
}
impl CommandPreparation {
    /// Validate and encode borrowed typed fields into the original fixed backing.
    /// # Errors
    /// Rejects changed identity, invalid parameters, overrides and oversized encoding.
    pub fn encode(mut self, request: &CommandRequest) -> Result<PreparedCommand, ViewError> {
        if request.expected != self.view.key {
            return Err(ViewError::new(
                ErrorKind::StaleView,
                "prepared request expected key differs from binding",
            )
            .with_key(self.view.key));
        }
        request.validate(&self.limits)?;
        if !request.knob_overrides.is_empty() {
            return Err(crate::invalid(
                "prepared commands require empty knob_overrides",
            ));
        }
        let mut counter = Counter {
            len: 0,
            max: self.buffer.capacity(),
        };
        serde_json::to_writer(&mut counter, request)
            .map_err(|_| exhausted("prepared command exceeds completion capacity"))?;
        header(RequestId(u64::MAX), counter.len, &self.limits)?;
        // The exact same production CommandRequest serializer writes the fields.
        serde_json::to_writer(self.buffer.as_mut_slice(), request)
            .map_err(|_| exhausted("prepared command exceeds completion capacity"))?;
        Ok(PreparedCommand {
            preparation: self,
            len: counter.len,
        })
    }
    /// Return the same backing for a complete local text outcome.
    #[must_use]
    pub fn into_buffer(self) -> CallerBuffer {
        self.buffer
    }
}
impl Client {
    fn owns_command_budget(&self, budget: &Arc<Budget>) -> bool {
        Arc::ptr_eq(&self.budget, budget)
            || self
                .command_budget
                .as_ref()
                .is_some_and(|lane| Arc::ptr_eq(lane, budget))
    }
    /// Allocate a command preparation buffer from the protected lane when configured.
    ///
    /// # Errors
    /// Refuses unavailable state, invalid layout, or exhausted protected capacity.
    pub fn reserve_command_buffer(&self, capacity: usize) -> Result<CallerBuffer, ViewError> {
        self.negotiated_limits()?;
        std::alloc::Layout::array::<u8>(capacity)
            .map_err(|_| exhausted("caller buffer capacity exceeds platform layout"))?;
        let bytes = u64::try_from(capacity)
            .map_err(|_| exhausted("caller buffer capacity exceeds byte credit"))?;
        let budget = self.command_budget.as_ref().unwrap_or(&self.budget).clone();
        let credit = CallerCredit {
            _credit: budget.reserve(bytes)?,
            budget,
        };
        Ok(CallerBuffer {
            backing: vec![0; capacity].into_boxed_slice(),
            credit,
        })
    }
    /// Actual negotiated minima after successful hello.
    /// # Errors
    /// Refuses before handshake and after close.
    pub fn negotiated_limits(&self) -> Result<&Limits, ViewError> {
        if self.closed || !self.ready {
            return Err(ViewError::new(
                ErrorKind::Unavailable,
                "local client handshake is not ready",
            ));
        }
        Ok(&self.limits)
    }
    /// Reserve declared retained backing from this client's existing byte ledger.
    /// # Errors
    /// Refuses before handshake, after close or when cache credit is exhausted.
    pub fn reserve_caller_bytes(&self, bytes: u64) -> Result<CallerCredit, ViewError> {
        self.negotiated_limits()?;
        Ok(CallerCredit {
            _credit: self.budget.reserve(bytes)?,
            budget: self.budget.clone(),
        })
    }
    /// Admit retained GUI backing without spending foreground replacement headroom.
    ///
    /// # Errors
    /// Refuses unavailable clients or insufficient resident capacity.
    pub fn reserve_foreground_resident_bytes(&self, bytes: u64) -> Result<CallerCredit, ViewError> {
        self.negotiated_limits()?;
        if let Some(pool) = &self.tile_pool {
            return Ok(CallerCredit {
                _credit: pool.reserve_resident(bytes)?,
                budget: pool.budget().clone(),
            });
        }
        self.reserve_caller_bytes(bytes)
    }
    /// Allocate initialized caller backing charged to foreground resident credit.
    ///
    /// # Errors
    /// Refuses an invalid layout or insufficient resident capacity.
    pub fn reserve_foreground_resident_buffer(
        &self,
        capacity: usize,
    ) -> Result<CallerBuffer, ViewError> {
        std::alloc::Layout::array::<u8>(capacity)
            .map_err(|_| exhausted("caller buffer capacity exceeds platform layout"))?;
        let bytes = u64::try_from(capacity)
            .map_err(|_| exhausted("caller buffer capacity exceeds byte credit"))?;
        let credit = self.reserve_foreground_resident_bytes(bytes)?;
        Ok(CallerBuffer {
            backing: vec![0; capacity].into_boxed_slice(),
            credit,
        })
    }
    /// Allocate exactly this many initialized bytes after layout and credit checks.
    /// # Errors
    /// Refuses an invalid allocation layout, unavailable client or exhausted credit.
    pub fn reserve_caller_buffer(&self, capacity: usize) -> Result<CallerBuffer, ViewError> {
        std::alloc::Layout::array::<u8>(capacity)
            .map_err(|_| exhausted("caller buffer capacity exceeds platform layout"))?;
        let bytes = u64::try_from(capacity)
            .map_err(|_| exhausted("caller buffer capacity exceeds byte credit"))?;
        let credit = self.reserve_caller_bytes(bytes)?;
        Ok(CallerBuffer {
            backing: vec![0; capacity].into_boxed_slice(),
            credit,
        })
    }
    fn prepared_binding(&self, view: DisplayRequest) -> Result<(), ViewError> {
        self.negotiated_limits()?;
        if view.connection != self.connection
            || self.display != Some(view)
            || self
                .lease_records
                .iter()
                .flatten()
                .all(|record| record.view != Some(view))
        {
            return Err(ViewError::new(
                ErrorKind::StaleView,
                "prepared command binding is no longer displayed",
            )
            .with_key(view.key));
        }
        if !self.view_is_valid(&view) {
            return Err(
                ViewError::new(ErrorKind::LeaseExpired, "displayed lease expired")
                    .with_key(view.key),
            );
        }
        Ok(())
    }
    /// Bind the caller's already admitted completion to the current displayed lease.
    /// # Errors
    /// Refuses another client's credit, unavailable state or an invalid displayed lease.
    pub fn command_preparation(
        &self,
        expected: ViewKey,
        completion: CallerBuffer,
    ) -> Result<CommandPreparation, ViewError> {
        if !self.owns_command_budget(&completion.credit.budget) {
            return Err(crate::invalid("caller buffer belongs to another client"));
        }
        self.negotiated_limits()?;
        let view = self.display.ok_or_else(|| {
            ViewError::new(ErrorKind::LeaseExpired, "no displayed lease").with_key(expected)
        })?;
        if view.key != expected {
            return Err(ViewError::new(
                ErrorKind::StaleView,
                "prepared request expected key differs from binding",
            )
            .with_key(expected));
        }
        self.prepared_binding(view)?;
        Ok(CommandPreparation {
            buffer: completion,
            view,
            limits: self.limits.clone(),
        })
    }
    /// Frame sealed fields and enqueue once through ordinary Engine admission.
    /// # Errors
    /// Refuses stale binding, changed limits, exhausted credit or ordinary capacity.
    pub fn submit_prepared_command(
        &mut self,
        prepared: PreparedCommand,
    ) -> Result<RequestId, ViewError> {
        let PreparedCommand { preparation, len } = prepared;
        if !self.owns_command_budget(&preparation.buffer.credit.budget) {
            return Err(ViewError::new(
                ErrorKind::StaleView,
                "prepared command binding is no longer displayed",
            )
            .with_key(preparation.view.key));
        }
        self.prepared_binding(preparation.view)?;
        // Limits may only become more restrictive at hello; reject changed policy
        // rather than re-materializing or revalidating caller Values here.
        if self.limits != preparation.limits {
            return Err(exhausted("prepared command negotiated limits changed"));
        }
        if (self.pending.len() as u64)
            .saturating_add(self.shared.internal_ordinary.load(Ordering::Acquire))
            >= self.limits.requests_per_client
        {
            return Err(exhausted("client in-flight request limit reached"));
        }
        let mut queue = self
            .shared
            .queue
            .try_lock()
            .map_err(|_| ViewError::new(ErrorKind::Busy, "client command admission is busy"))?;
        if queue.commands.len() as u64 >= self.limits.requests_per_client
            || (self.pending.len() as u64)
                .saturating_add(self.shared.internal_ordinary.load(Ordering::Acquire))
                >= self.limits.requests_per_client
        {
            return Err(exhausted("client command queue is full"));
        }
        let id = RequestId(queue.next);
        let next = queue
            .next
            .checked_add(1)
            .ok_or_else(|| exhausted("request IDs exhausted"))?;
        let frame_header = header(id, len, &self.limits)?;
        let capacity = HEADER_BYTES
            .checked_add(envelope_bytes(id, len)?)
            .ok_or_else(|| exhausted("prepared command envelope exceeds limits"))?;
        // Command/Pending/Flight and queue storage are covered by client
        // bookkeeping. This concrete additional Arc has its own actual layout.
        // Rust 1.99.0 b940084d7 alloc/src/sync.rs:376-388,416-424 boxes a
        // repr(C, align(2)) ArcInner with two atomic usize counters and Credit.
        // The pinned layout test checks counter size/alignment, field padding,
        // final alignment and the actual admission delta against that source.
        // See rust-arc-layout and the pinned Box/Global path in view-transport.
        let credit_owner_bytes = std::alloc::Layout::new::<[usize; 2]>()
            .extend(std::alloc::Layout::new::<Credit>())
            .map_err(|_| exhausted("prepared credit owner layout exceeds platform capacity"))?
            .0
            .pad_to_align()
            .size();
        let response_budget = self
            .command_budget
            .as_ref()
            .map(|lane| lane.partition_accounted(worker::command_response_allowance(&self.limits)?))
            .transpose()?;
        let credit = self
            .command_budget
            .as_ref()
            .unwrap_or(&self.budget)
            .reserve((capacity + credit_owner_bytes) as u64)?;
        let mut wire = Vec::with_capacity(capacity);
        wire.extend_from_slice(&frame_header);
        worker::write_command_envelope(&mut wire, id, |writer| {
            writer.write_all(&preparation.buffer.as_slice()[..len])
        })
        .map_err(|_| exhausted("prepared command framing failed"))?;
        let cancelled = Arc::new(AtomicBool::new(false));
        let scope = RequestScope::Engine;
        queue.commands.push_back(Command {
            id,
            expectation: decode::Expectation::CommandRequest(preparation.view.key),
            wire,
            response_budget,
            stamp: Stamp {
                connection: self.connection,
                generation: 0,
                request: id.0,
            },
            cancelled: cancelled.clone(),
            credit,
            scope,
            started: Instant::now(),
        });
        self.pending.insert(
            id,
            Pending {
                cancelled,
                tile: false,
                prefetch: false,
                release: false,
                scope,
                tile_transaction: None,
                foreground_scratch: None,
            },
        );
        queue.next = next;
        Ok(id)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "test fixtures")]
mod tests {
    use super::super::*;
    use crate::{LeaseId, SessionId, request::CommandRequest};
    use serde_json::json;

    // Independent compiler layout of ArcInner at the pinned Rust source:
    // b940084d7eb6a299eb4bfeb8e34901bc051e7ac4/library/alloc/src/sync.rs:376-388.
    // This is a requested-layout witness, not a stable Arc ABI or malloc size.
    #[repr(C, align(2))]
    struct PinnedArcInner<T> {
        strong: std::sync::atomic::AtomicUsize,
        weak: std::sync::atomic::AtomicUsize,
        data: T,
    }

    #[test]
    fn prepared_credit_owner_matches_pinned_arc_inner_layout() {
        use std::{
            alloc::Layout,
            mem::{align_of, offset_of, size_of},
            sync::atomic::AtomicUsize,
        };
        type Inner = PinnedArcInner<crate::cache::Credit>;
        assert_eq!(
            Layout::new::<[AtomicUsize; 2]>(),
            Layout::new::<[usize; 2]>()
        );
        assert_eq!(offset_of!(Inner, strong), 0);
        assert_eq!(offset_of!(Inner, weak), size_of::<AtomicUsize>());
        let inner = Layout::new::<Inner>();
        let data_offset = offset_of!(Inner, data);
        assert_eq!(data_offset % align_of::<crate::cache::Credit>(), 0);
        assert_eq!(inner.size() % inner.align(), 0);
        let mut client = client();
        let baseline = client.retained_bytes();
        let ready = prepared(&client);
        let id = client.submit_prepared_command(ready).unwrap();
        let command = client
            .shared
            .queue
            .lock()
            .unwrap()
            .commands
            .pop_front()
            .unwrap();
        assert_eq!(
            client.retained_bytes() - baseline,
            (command.wire.capacity() + inner.size()) as u64
        );
        eprintln!(
            "pinned Rust b940084d7 ArcInner<Credit>: Credit size={} align={}, counters size={} align={}, data offset={data_offset}, inner size={} align={}, final frame={}, admission delta={}",
            size_of::<crate::cache::Credit>(),
            align_of::<crate::cache::Credit>(),
            size_of::<[AtomicUsize; 2]>(),
            align_of::<[AtomicUsize; 2]>(),
            inner.size(),
            inner.align(),
            command.wire.capacity(),
            client.retained_bytes() - baseline
        );
        drop(command);
        client.pending.remove(&id);
        assert_eq!(client.retained_bytes(), baseline);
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
    fn client() -> Client {
        let (mut client, _) = super::super::tests::fixture(Limits::default());
        let lease = Lease {
            lease: LeaseId(7),
            key: key(),
            idle_ms: 60000,
        };
        fixture_install(&mut client, 0, lease.clone());
        client.begin_view(lease);
        client
    }
    fn request() -> CommandRequest {
        CommandRequest {
            expected: key(),
            registry_id: "io.write_def".into(),
            params: json!({"path":"a \"quoted\" \\ Ω.def", "list":["é", 3], "fallback":{"nested":[true, null]}}),
            knob_overrides: BTreeMap::new(),
        }
    }
    fn prepared(client: &Client) -> super::PreparedCommand {
        client
            .command_preparation(key(), client.reserve_caller_buffer(4096).unwrap())
            .unwrap()
            .encode(&request())
            .unwrap()
    }
    fn error(error: ViewError, kind: ErrorKind, code: i32, message: &str) {
        assert_eq!(error.kind, kind);
        assert_eq!(error.kind.code(), code);
        assert_eq!(error.message, message);
        if matches!(kind, ErrorKind::StaleView | ErrorKind::LeaseExpired) {
            assert_eq!(error.key, Some(key()));
            assert_eq!(error.session, Some(key().session));
        }
        drop(error);
    }
    #[test]
    fn prepared_command_matches_typed_wire() {
        let mut sealed = client();
        let mut typed = client();
        let ready = prepared(&sealed);
        assert_eq!(sealed.shared.queue.lock().unwrap().next, 2);
        let id = sealed.submit_prepared_command(ready).unwrap();
        assert_eq!(
            typed.submit(&Request::CommandRequest(request())).unwrap(),
            id
        );
        let queue = sealed.shared.queue.lock().unwrap();
        let command = queue.commands.front().unwrap();
        assert_eq!(
            command.wire,
            typed
                .shared
                .queue
                .lock()
                .unwrap()
                .commands
                .front()
                .unwrap()
                .wire
        );
        assert!(matches!(command.scope, RequestScope::Engine));
        assert!(
            matches!(command.expectation, decode::Expectation::CommandRequest(expected) if expected == key())
        );
        let value: serde_json::Value = serde_json::from_slice(&command.wire[24..]).unwrap();
        assert_eq!(value["method"], "command_request");
        assert_eq!(value["params"], serde_json::to_value(request()).unwrap());
    }
    #[test]
    fn prepared_typed_validation_is_not_bypassed() {
        let client = client();
        let mut invalid = request();
        invalid.registry_id.clear();
        let failure = client
            .command_preparation(key(), client.reserve_caller_buffer(4096).unwrap())
            .unwrap()
            .encode(&invalid)
            .unwrap_err();
        error(
            failure,
            ErrorKind::InvalidParams,
            -32602,
            "registry_id must not be empty",
        );
        invalid = request();
        invalid.knob_overrides.insert("x".into(), json!(1));
        let failure = client
            .command_preparation(key(), client.reserve_caller_buffer(4096).unwrap())
            .unwrap()
            .encode(&invalid)
            .unwrap_err();
        error(
            failure,
            ErrorKind::InvalidParams,
            -32602,
            "prepared commands require empty knob_overrides",
        );
        for (field, message) in [
            (
                "registry",
                "registry_id exceeds the configured or protocol string limit",
            ),
            (
                "nested",
                "params string exceeds the configured or protocol string limit",
            ),
        ] {
            let mut invalid = request();
            if field == "registry" {
                invalid.registry_id = "x".repeat(4097);
            } else {
                invalid.params = json!({"outer":[{"inner":"é".repeat(2049)}]});
            }
            error(
                client
                    .command_preparation(key(), client.reserve_caller_buffer(8192).unwrap())
                    .unwrap()
                    .encode(&invalid)
                    .unwrap_err(),
                ErrorKind::InvalidParams,
                -32602,
                message,
            );
        }
        let mut invalid = request();
        invalid.expected.revision += 1;
        error(
            client
                .command_preparation(key(), client.reserve_caller_buffer(4096).unwrap())
                .unwrap()
                .encode(&invalid)
                .unwrap_err(),
            ErrorKind::StaleView,
            -32002,
            "prepared request expected key differs from binding",
        );
        assert_eq!(client.shared.queue.lock().unwrap().next, 2);
        assert!(client.pending.is_empty());
        assert!(client.shared.queue.lock().unwrap().commands.is_empty());
    }
    #[test]
    fn prepared_binding_rechecks_before_enqueue() {
        let mut client = client();
        let other = self::client();
        error(
            client
                .command_preparation(key(), other.reserve_caller_buffer(4096).unwrap())
                .unwrap_err(),
            ErrorKind::InvalidParams,
            -32602,
            "caller buffer belongs to another client",
        );
        let ready = prepared(&client);
        client.connection += 1;
        error(
            client.submit_prepared_command(ready).unwrap_err(),
            ErrorKind::StaleView,
            -32002,
            "prepared command binding is no longer displayed",
        );
        assert_eq!(client.shared.queue.lock().unwrap().next, 2);
        assert!(client.pending.is_empty());
        assert!(client.shared.queue.lock().unwrap().commands.is_empty());
    }
    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "one refusal matrix pins identical no-enqueue and credit assertions for every admission guard"
    )]
    fn prepared_binding_rechecks_all_admission_refusals() {
        for case in [
            "other",
            "reconnect",
            "display",
            "promote",
            "expired",
            "closed",
            "not_ready",
            "caps",
            "inflight",
            "queue",
            "credit",
            "busy",
            "id",
        ] {
            let mut client = client();
            let ready = prepared(&client);
            let shared = client.shared.clone();
            let mut hold = None;
            let mut lock = None;
            let (kind, code, message) = match case {
                "other" => {
                    client.budget = Budget::new(client.limits.cache_bytes);
                    (
                        ErrorKind::StaleView,
                        -32002,
                        "prepared command binding is no longer displayed",
                    )
                }
                "reconnect" => {
                    client.connection += 1;
                    client.display.as_mut().unwrap().connection = client.connection;
                    (
                        ErrorKind::StaleView,
                        -32002,
                        "prepared command binding is no longer displayed",
                    )
                }
                "display" => {
                    client.display.as_mut().unwrap().generation += 1;
                    (
                        ErrorKind::StaleView,
                        -32002,
                        "prepared command binding is no longer displayed",
                    )
                }
                "promote" => {
                    let replacement = Lease {
                        lease: LeaseId(8),
                        key: ViewKey {
                            revision: 1,
                            ..key()
                        },
                        idle_ms: 60000,
                    };
                    fixture_install(&mut client, 1, replacement.clone());
                    let candidate = client.stage_view(replacement).unwrap();
                    client.promote_view(&candidate).unwrap();
                    (
                        ErrorKind::StaleView,
                        -32002,
                        "prepared command binding is no longer displayed",
                    )
                }
                "expired" => {
                    client.shared.signals[0]
                        .incarnation
                        .store(0, Ordering::Release);
                    (ErrorKind::LeaseExpired, -32003, "displayed lease expired")
                }
                "closed" => {
                    client.closed = true;
                    (
                        ErrorKind::Unavailable,
                        -32008,
                        "local client handshake is not ready",
                    )
                }
                "not_ready" => {
                    client.ready = false;
                    (
                        ErrorKind::Unavailable,
                        -32008,
                        "local client handshake is not ready",
                    )
                }
                "caps" => {
                    client.limits.json_bytes -= 1;
                    (
                        ErrorKind::ResourceExhausted,
                        -32004,
                        "prepared command negotiated limits changed",
                    )
                }
                "inflight" => {
                    client
                        .shared
                        .internal_ordinary
                        .store(client.limits.requests_per_client, Ordering::Release);
                    (
                        ErrorKind::ResourceExhausted,
                        -32004,
                        "client in-flight request limit reached",
                    )
                }
                "queue" => {
                    for _ in 0..client.limits.requests_per_client {
                        client
                            .submit(&Request::SessionStatus(crate::request::SessionStatus {}))
                            .unwrap();
                    }
                    client.pending.clear();
                    (
                        ErrorKind::ResourceExhausted,
                        -32004,
                        "client command queue is full",
                    )
                }
                "credit" => {
                    hold = Some(
                        client
                            .reserve_caller_bytes(
                                client.limits.cache_bytes - client.retained_bytes(),
                            )
                            .unwrap(),
                    );
                    (
                        ErrorKind::ResourceExhausted,
                        -32004,
                        "client cache_bytes exhausted",
                    )
                }
                "busy" => {
                    lock = Some(shared.queue.lock().unwrap());
                    (ErrorKind::Busy, -32007, "client command admission is busy")
                }
                "id" => {
                    client.shared.queue.lock().unwrap().next = u64::MAX;
                    (
                        ErrorKind::ResourceExhausted,
                        -32004,
                        "request IDs exhausted",
                    )
                }
                _ => unreachable!(),
            };
            let next = lock.as_ref().map_or_else(
                || client.shared.queue.lock().unwrap().next,
                |queue| queue.next,
            );
            let queued = lock.as_ref().map_or_else(
                || client.shared.queue.lock().unwrap().commands.len(),
                |queue| queue.commands.len(),
            );
            let queued_wire = lock.as_ref().map_or_else(
                || {
                    client
                        .shared
                        .queue
                        .lock()
                        .unwrap()
                        .commands
                        .iter()
                        .map(|command| command.wire.clone())
                        .collect::<Vec<_>>()
                },
                |queue| {
                    queue
                        .commands
                        .iter()
                        .map(|command| command.wire.clone())
                        .collect::<Vec<_>>()
                },
            );
            error(
                client.submit_prepared_command(ready).unwrap_err(),
                kind,
                code,
                message,
            );
            drop(lock);
            drop(hold);
            let queue = client.shared.queue.lock().unwrap();
            assert_eq!(queue.next, next, "{case}");
            assert_eq!(queue.commands.len(), queued, "{case}");
            assert_eq!(
                queue
                    .commands
                    .iter()
                    .map(|command| command.wire.clone())
                    .collect::<Vec<_>>(),
                queued_wire,
                "{case}"
            );
            assert!(client.pending.is_empty(), "{case}");
        }
    }
    #[test]
    fn prepared_envelope_and_fixed_backing_are_exact() {
        let client = client();
        let baseline = client.retained_bytes();
        let request = request();
        let len = serde_json::to_vec(&request).unwrap().len();
        let buffer = client.reserve_caller_buffer(len).unwrap();
        let prepared = client
            .command_preparation(key(), buffer)
            .unwrap()
            .encode(&request)
            .unwrap();
        assert_eq!(prepared.len, len);
        assert_eq!(
            &prepared.preparation.buffer.as_slice()[..len],
            serde_json::to_vec(&request).unwrap()
        );
        drop(prepared);
        error(
            client
                .command_preparation(key(), client.reserve_caller_buffer(len - 1).unwrap())
                .unwrap()
                .encode(&request)
                .unwrap_err(),
            ErrorKind::ResourceExhausted,
            -32004,
            "prepared command exceeds completion capacity",
        );
        assert_eq!(client.retained_bytes(), baseline);
        for max in [
            super::envelope_bytes(RequestId(u64::MAX), len).unwrap() - 1,
            super::envelope_bytes(RequestId(u64::MAX), len).unwrap(),
        ] {
            let mut client = self::client();
            client.limits.json_bytes = max as u64;
            let result = client
                .command_preparation(key(), client.reserve_caller_buffer(4096).unwrap())
                .unwrap()
                .encode(&request);
            if max == super::envelope_bytes(RequestId(u64::MAX), len).unwrap() {
                assert!(result.is_ok());
            } else {
                error(
                    result.unwrap_err(),
                    ErrorKind::ResourceExhausted,
                    -32004,
                    "JSON payload exceeds limit",
                );
            }
            assert_eq!(client.shared.queue.lock().unwrap().next, 2);
        }
        let mut escaped = request.clone();
        escaped.params = json!({"path":"\"".repeat(100)});
        let input_len = serde_json::to_vec(&escaped).unwrap().len();
        assert!(input_len > len);
        error(
            client
                .command_preparation(key(), client.reserve_caller_buffer(len).unwrap())
                .unwrap()
                .encode(&escaped)
                .unwrap_err(),
            ErrorKind::ResourceExhausted,
            -32004,
            "prepared command exceeds completion capacity",
        );
    }
    #[test]
    fn prepared_framing_cost_at_negotiated_limit() {
        fn send<T: Send>() {}
        send::<super::CallerCredit>();
        send::<super::CallerBuffer>();
        send::<super::CommandPreparation>();
        send::<super::PreparedCommand>();
        let mut client = client();
        let j = usize::try_from(
            client
                .negotiated_limits()
                .unwrap()
                .json_bytes
                .min(client.negotiated_limits().unwrap().frame_bytes),
        )
        .unwrap();
        let mut request = request();
        request.params = serde_json::Value::Array(vec![json!("x".repeat(4096)); 255]);
        let target = j - super::envelope_bytes(RequestId(u64::MAX), 0).unwrap();
        let len = serde_json::to_vec(&request).unwrap().len();
        let remainder = target - len - 3;
        assert!(remainder <= 4096);
        request
            .params
            .as_array_mut()
            .unwrap()
            .push(json!("x".repeat(remainder)));
        assert_eq!(serde_json::to_vec(&request).unwrap().len(), target);
        let baseline = client.retained_bytes();
        let mut costs = Vec::new();
        for _ in 0..16 {
            let ready = client
                .command_preparation(key(), client.reserve_caller_buffer(j).unwrap())
                .unwrap()
                .encode(&request)
                .unwrap();
            let before = Instant::now();
            let id = client.submit_prepared_command(ready).unwrap();
            costs.push(before.elapsed());
            let command = client
                .shared
                .queue
                .lock()
                .unwrap()
                .commands
                .pop_front()
                .unwrap();
            assert_eq!(command.wire.capacity(), command.wire.len());
            assert!(command.wire.len() <= j + crate::frame::HEADER_BYTES);
            drop(command);
            client.pending.remove(&id);
            assert_eq!(client.retained_bytes(), baseline);
        }
        costs.sort();
        eprintln!(
            "prepared framing J={j} bytes, fields={target}, 16 samples median={:?} max={:?}",
            costs[8], costs[15]
        );
    }
    #[test]
    fn caller_and_prepared_credit_follows_actual_drop() {
        let mut client = client();
        let baseline = client.retained_bytes();
        let input = client.reserve_caller_bytes(101).unwrap();
        let input_backing = vec![0u8; 101].into_boxed_slice();
        let description = client.reserve_caller_bytes(203).unwrap();
        let description_backing = vec![0u8; 203].into_boxed_slice();
        assert_eq!(std::alloc::Layout::for_value(&*input_backing).size(), 101);
        assert_eq!(
            std::alloc::Layout::for_value(&*description_backing).size(),
            203
        );
        let mut buffer = client.reserve_caller_buffer(4096).unwrap();
        assert_eq!(buffer.capacity(), 4096);
        assert_eq!(
            std::alloc::Layout::for_value(buffer.as_slice()).size(),
            4096
        );
        assert_eq!(buffer.as_slice(), &[0; 4096]);
        buffer.as_mut_slice()[..2].copy_from_slice("é".as_bytes());
        let address = buffer.as_slice().as_ptr();
        assert_eq!(client.retained_bytes(), baseline + 101 + 203 + 4096);
        let buffer = client
            .command_preparation(key(), buffer)
            .unwrap()
            .into_buffer();
        assert_eq!(buffer.as_slice().as_ptr(), address);
        let ready = client
            .command_preparation(key(), buffer)
            .unwrap()
            .encode(&request())
            .unwrap();
        assert_eq!(client.retained_bytes(), baseline + 4400);
        client.cache.clear();
        assert_eq!(client.retained_bytes(), baseline + 4400);
        drop(ready);
        drop(input_backing);
        drop(input);
        drop(description_backing);
        drop(description);
        assert_eq!(client.retained_bytes(), baseline);
        for _ in 0..20 {
            drop(prepared(&client));
            assert_eq!(client.retained_bytes(), baseline);
        }
        let ready = prepared(&client);
        let backing_bytes = ready.preparation.buffer.capacity() as u64;
        let id = client.submit_prepared_command(ready).unwrap();
        let mut queue = client.shared.queue.lock().unwrap();
        let command = queue.commands.pop_front().unwrap();
        assert_eq!(command.wire.len(), command.wire.capacity());
        let layout = std::alloc::Layout::new::<PinnedArcInner<crate::cache::Credit>>();
        let final_bytes = command.wire.capacity() as u64 + layout.size() as u64;
        assert_eq!(client.retained_bytes(), baseline + final_bytes);
        assert!(final_bytes < backing_bytes);
        drop(queue);
        client.cancel(id);
        client.cache.clear();
        assert_eq!(client.retained_bytes(), baseline + final_bytes);
        let budget = client.budget.clone();
        drop(client);
        assert_eq!(budget.used(), final_bytes);
        drop(command);
        assert_eq!(budget.used(), 0);
        let client = self::client();
        let budget = client.budget.clone();
        let ready = prepared(&client);
        drop(client);
        assert_eq!(budget.used(), 4096);
        drop(ready);
        assert_eq!(budget.used(), 0);
    }
    #[test]
    fn prepared_final_frame_credit_covers_live_overlap() {
        for missing_byte in [0, 1] {
            let mut client = client();
            let ready = prepared(&client);
            let layout = std::alloc::Layout::new::<PinnedArcInner<crate::cache::Credit>>();
            let frame_bytes = super::envelope_bytes(RequestId(2), ready.len).unwrap()
                + crate::frame::HEADER_BYTES;
            let needed = (frame_bytes + layout.size()) as u64;
            let hold = client
                .reserve_caller_bytes(
                    client.limits.cache_bytes - client.retained_bytes() - needed + missing_byte,
                )
                .unwrap();
            let result = client.submit_prepared_command(ready);
            if missing_byte == 1 {
                error(
                    result.unwrap_err(),
                    ErrorKind::ResourceExhausted,
                    -32004,
                    "client cache_bytes exhausted",
                );
                assert_eq!(client.shared.queue.lock().unwrap().next, 2);
                assert!(client.pending.is_empty());
                assert!(client.shared.queue.lock().unwrap().commands.is_empty());
            } else {
                assert_eq!(result.unwrap(), RequestId(2));
                assert_eq!(
                    client
                        .shared
                        .queue
                        .lock()
                        .unwrap()
                        .commands
                        .front()
                        .unwrap()
                        .wire
                        .capacity(),
                    frame_bytes
                );
                assert_eq!(client.retained_bytes(), client.limits.cache_bytes - 4096);
            }
            drop(hold);
        }
    }
    #[test]
    fn prepared_reservations_require_ready_client_and_valid_layout() {
        let mut client = client();
        let baseline = client.retained_bytes();
        for closed in [false, true] {
            client.ready = false;
            client.closed = closed;
            error(
                client.negotiated_limits().unwrap_err(),
                ErrorKind::Unavailable,
                -32008,
                "local client handshake is not ready",
            );
            error(
                client.reserve_caller_bytes(1).unwrap_err(),
                ErrorKind::Unavailable,
                -32008,
                "local client handshake is not ready",
            );
            error(
                client.reserve_caller_buffer(1).unwrap_err(),
                ErrorKind::Unavailable,
                -32008,
                "local client handshake is not ready",
            );
            assert_eq!(client.retained_bytes(), baseline);
        }
        client.ready = true;
        client.closed = false;
        error(
            client.reserve_caller_buffer(usize::MAX).unwrap_err(),
            ErrorKind::ResourceExhausted,
            -32004,
            "caller buffer capacity exceeds platform layout",
        );
        assert_eq!(client.retained_bytes(), baseline);
        client.limits.json_bytes = 1234;
        assert_eq!(client.negotiated_limits().unwrap().json_bytes, 1234);
    }
}
