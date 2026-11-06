use super::{
    ClientEvent, Command as ClientCommand, LeaseIdentity, LeaseLedger, LeaseRecord, LeaseRole,
    LocalTarget, RequestScope, Shared, ViewReply,
    decode::{Expectation, ResponseDecoder},
    terminal_error,
};
use crate::{
    RequestId,
    cache::{Budget, Credit, ReplyHandle, Stamp},
    error::{ErrorKind, ViewError},
    frame::{Frame, FrameKind, encode_frame},
    limits::Limits,
    request::{CancelQuery, Hello, ReleaseLease, RenewLease, Request, Version},
};
use rustix::{
    event::{PollFd, PollFlags, poll},
    fs::{OFlags, fcntl_getfl, fcntl_setfl},
};
use serde::Serialize;
use std::{
    collections::{BTreeMap, VecDeque},
    io::{self, Read, Write},
    os::fd::AsFd,
    process::{Child, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{SyncSender, TrySendError},
    },
    time::{Duration, Instant},
};
struct Process(Child);
pub(super) fn run_guarded(
    shared: &Shared,
    events: &SyncSender<ClientEvent>,
    connection: u64,
    run: impl FnOnce(),
) {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run));
    if result.is_err() {
        drop(result);
        report_terminal(
            shared,
            events,
            connection,
            ViewError::new(ErrorKind::Unavailable, "local client worker failed"),
        );
    }
}
fn queue_event(
    events: &SyncSender<ClientEvent>,
    event: ClientEvent,
    wake: Option<&super::WakeNotifier>,
) -> Result<(), TrySendError<ClientEvent>> {
    events.try_send(event)?;
    if let Some(wake) = wake {
        wake();
    }
    Ok(())
}
fn feed_with_review(
    decoder: &mut ResponseDecoder,
    bytes: &[u8],
    shared: &Shared,
) -> Result<Vec<super::DecodedResponse>, ViewError> {
    let responses = decoder.feed(bytes);
    #[cfg(feature = "review-metrics")]
    {
        let (tiles, nanos) = decoder.take_review_counters();
        super::review_add(&shared.review.decoded_tiles, tiles);
        super::review_add(&shared.review.tile_decode_ns, nanos);
    }
    #[cfg(not(feature = "review-metrics"))]
    let _ = shared;
    responses
}
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        if let Err(error) = self.0.wait() {
            eprintln!("Cannot reap local rpc-proxy: {error}");
        }
    }
}
#[cfg(test)]
mod shutdown_tests {
    use super::*;
    #[cfg(feature = "review-metrics")]
    #[test]
    fn review_times_failed_correlated_tile_metadata() {
        let limits = Limits::default();
        let key = crate::ViewKey {
            session: crate::SessionId([3; 16]),
            design: 1,
            generation: 0,
            epoch: 1,
            revision: 0,
        };
        let query = crate::request::TileQuery {
            bounds: crate::request::TileBounds::Clipped,
            lease: crate::LeaseId(1),
            key,
            rect: sc_core::geom::Rect::new(
                sc_core::geom::Point { x: 0, y: 0 },
                sc_core::geom::Point { x: 10, y: 10 },
            ),
            lod: 2,
            min_area: 0,
            layers: vec![crate::request::LayerKind::Instances],
            max_records: 1,
        };
        let mut decoder = ResponseDecoder::new(limits.clone()).unwrap();
        decoder
            .expect(RequestId(7), &Request::TileQuery(query))
            .unwrap();
        let payload = serde_json::to_vec(
            &serde_json::json!({"jsonrpc":"2.0","id":"7","result":{"bad":true}}),
        )
        .unwrap();
        let bytes = encode_frame(
            &Frame {
                kind: FrameKind::Json,
                request_id: 7,
                payload,
            },
            &limits,
        )
        .unwrap();
        assert!(decoder.feed(&bytes).is_err());
        let (tiles, nanos) = decoder.take_review_counters();
        assert_eq!(tiles, 0);
        assert!(nanos > 0);
    }
    #[cfg(feature = "review-metrics")]
    #[test]
    fn review_counts_valid_tile_before_malformed_frame_in_same_feed() {
        let limits = Limits::default();
        let (client, _) = crate::client::tests::fixture(limits.clone());
        let key = crate::ViewKey {
            session: crate::SessionId([3; 16]),
            design: 1,
            generation: 0,
            epoch: 1,
            revision: 0,
        };
        let query = crate::request::TileQuery {
            bounds: crate::request::TileBounds::Clipped,
            lease: crate::LeaseId(1),
            key,
            rect: sc_core::geom::Rect::new(
                sc_core::geom::Point { x: 0, y: 0 },
                sc_core::geom::Point { x: 10, y: 10 },
            ),
            lod: 2,
            min_area: 0,
            layers: vec![crate::request::LayerKind::Instances],
            max_records: 1,
        };
        let mut decoder = ResponseDecoder::new(limits.clone()).unwrap();
        decoder
            .expect(RequestId(7), &Request::TileQuery(query))
            .unwrap();
        let metadata = crate::response::QueryResult {
            key,
            data: crate::response::TileMetadata {
                tile_id: 42,
                unavailable_layers: vec![],
                technology_layers: vec![],
            },
            truncated: false,
            next: None,
        };
        let payload =
            serde_json::to_vec(&serde_json::json!({"jsonrpc":"2.0","id":"7","result":metadata}))
                .unwrap();
        let mut bytes = encode_frame(
            &Frame {
                kind: FrameKind::Json,
                request_id: 7,
                payload,
            },
            &limits,
        )
        .unwrap();
        let tile = crate::tile::Tile {
            key,
            tile_id: 42,
            lod: 2,
            records: vec![],
            label_pool: vec![],
        };
        let payload = crate::tile::encode_tile(&tile, &limits).unwrap();
        bytes.extend(
            encode_frame(
                &Frame {
                    kind: FrameKind::Tile,
                    request_id: 7,
                    payload,
                },
                &limits,
            )
            .unwrap(),
        );
        bytes.extend([0_u8; 24]);
        let error = feed_with_review(&mut decoder, &bytes, &client.shared).unwrap_err();
        assert_eq!(error.kind, ErrorKind::InvalidRequest);
        let counters = client.review_counters().unwrap();
        assert_eq!(counters.decoded_tiles, 1);
        assert!(counters.tile_decode_ns > 0);
    }
    #[test]
    fn queued_client_events_wake_only_after_delivery() {
        let (client, _) = crate::client::tests::fixture(Limits::default());
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = count.clone();
        let wake: super::super::WakeNotifier = Arc::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        });
        let event = || {
            ClientEvent::Disconnected(terminal_error(
                unavailable("test disconnect"),
                &client.shared,
                client.connection,
            ))
        };
        queue_event(&tx, event(), Some(&wake)).unwrap();
        let Err(TrySendError::Full(deferred)) = queue_event(&tx, event(), Some(&wake)) else {
            panic!("bounded queue must retain the second event")
        };
        assert_eq!(count.load(Ordering::SeqCst), 1);
        rx.recv().unwrap();
        queue_event(&tx, deferred, Some(&wake)).unwrap();
        assert_eq!(count.load(Ordering::SeqCst), 2);
    }
    #[test]
    fn worker_panic_publishes_disconnect_and_wake() {
        let (mut client, _) = crate::client::tests::fixture(Limits::default());
        let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = count.clone();
        Arc::get_mut(&mut client.shared).unwrap().wake = Some(Arc::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        }));
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        run_guarded(&client.shared, &tx, client.connection, || {
            panic!("private payload")
        });
        let ClientEvent::Disconnected(error) = rx.recv().unwrap() else {
            panic!("expected disconnect")
        };
        assert_eq!(error.kind, ErrorKind::Unavailable);
        assert!(error.message.contains("local client worker failed"));
        assert!(!error.message.contains("private payload"));
        assert_eq!(count.load(Ordering::SeqCst), 1);
    }
    #[test]
    fn worker_panic_waits_for_full_event_queue_to_drain() {
        let (mut client, _) = crate::client::tests::fixture(Limits::default());
        let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = count.clone();
        Arc::get_mut(&mut client.shared).unwrap().wake = Some(Arc::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        }));
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        queue_event(
            &tx,
            ClientEvent::Disconnected(terminal_error(
                unavailable("first"),
                &client.shared,
                client.connection,
            )),
            client.shared.wake.as_ref(),
        )
        .unwrap();
        let shared = client.shared.clone();
        let connection = client.connection;
        let worker =
            std::thread::spawn(move || run_guarded(&shared, &tx, connection, || panic!("private")));
        assert!(matches!(
            rx.recv_timeout(Duration::from_secs(2)),
            Ok(ClientEvent::Disconnected(_))
        ));
        let ClientEvent::Disconnected(error) = rx.recv_timeout(Duration::from_secs(2)).unwrap()
        else {
            panic!("expected terminal failure")
        };
        worker.join().unwrap();
        assert_eq!(error.message, "local client worker failed");
        assert_eq!(count.load(Ordering::SeqCst), 2);
    }
    #[test]
    fn client_drop_is_nonblocking_and_completion_waits_until_proxy_is_reaped() {
        let (mut client, _events) = crate::client::tests::fixture(Limits::default());
        let shared = client.shared.clone();
        let (started_tx, started) = std::sync::mpsc::sync_channel(1);
        let (stopped_tx, stopped) = std::sync::mpsc::sync_channel(1);
        let (release_tx, release) = std::sync::mpsc::sync_channel(1);
        let (reaped_tx, reaped) = std::sync::mpsc::sync_channel(1);
        client.worker = Some(std::thread::spawn(move || {
            let process = Process(
                Command::new("sleep")
                    .arg("60")
                    .spawn()
                    .unwrap_or_else(|e| panic!("spawn `sleep` from PATH: {e}")),
            );
            started_tx.send(process.0.id()).unwrap();
            while !shared.stop.load(Ordering::Acquire) {
                std::thread::yield_now();
            }
            stopped_tx.send(()).unwrap();
            release.recv().unwrap();
            drop(process);
            reaped_tx.send(()).unwrap();
        }));
        let pid = started.recv_timeout(Duration::from_secs(2)).unwrap();
        let shutdown = client.take_shutdown().unwrap();
        assert!(
            client.take_shutdown().is_none(),
            "completion ownership was duplicated"
        );
        let before = Instant::now();
        drop(client);
        assert!(
            before.elapsed() < Duration::from_millis(50),
            "client drop waited on its worker"
        );
        stopped.recv_timeout(Duration::from_secs(2)).unwrap();
        let (finished_tx, finished) = std::sync::mpsc::sync_channel(1);
        let owner = std::thread::spawn(move || {
            shutdown.finish().unwrap();
            finished_tx.send(()).unwrap();
        });
        let early = finished.recv_timeout(Duration::from_millis(100)).is_ok();
        release_tx.send(()).unwrap();
        owner.join().unwrap();
        reaped.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(!early, "completion returned before proxy reaping");
        assert!(
            !Command::new("kill")
                .args(["-0", &pid.to_string()])
                .stderr(Stdio::null())
                .status()
                .unwrap_or_else(|e| panic!("spawn `kill` from PATH: {e}"))
                .success(),
            "owned proxy child survives completion"
        );
    }
    #[test]
    fn completion_preserves_worker_panic_after_owned_proxy_cleanup() {
        let (mut client, _events) = crate::client::tests::fixture(Limits::default());
        let (started_tx, started) = std::sync::mpsc::sync_channel(1);
        client.worker = Some(std::thread::spawn(move || {
            let process = Process(
                Command::new("sleep")
                    .arg("60")
                    .spawn()
                    .unwrap_or_else(|e| panic!("spawn `sleep` from PATH: {e}")),
            );
            started_tx.send(process.0.id()).unwrap();
            panic!("proxy worker panic");
        }));
        let pid = started.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(
            client.take_shutdown().unwrap().finish(),
            Err("local client worker panicked".into())
        );
        assert!(
            !Command::new("kill")
                .args(["-0", &pid.to_string()])
                .stderr(Stdio::null())
                .status()
                .unwrap_or_else(|e| panic!("spawn `kill` from PATH: {e}"))
                .success()
        );
    }
}
#[derive(Clone, Copy)]
enum Audience {
    Caller,
    Worker,
}
#[derive(Clone, Copy)]
enum DeadlineKind {
    Display,
    Session,
    Engine,
    Retired,
}
impl DeadlineKind {
    fn soft(self) -> bool {
        matches!(self, Self::Display | Self::Session)
    }
}
struct Flight {
    cancelled: Arc<AtomicBool>,
    cancel_sent: bool,
    deadline: Instant,
    started: Instant,
    credit: Arc<Credit>,
    audience: Audience,
    control: bool,
    deadline_kind: DeadlineKind,
    operation: LeaseOperation,
    key: Option<crate::ViewKey>,
    scope: RequestScope,
}
enum LeaseOperation {
    None,
    Renew,
    Release,
}
impl Flight {
    fn internal(&self) -> bool {
        matches!(self.audience, Audience::Worker)
    }
    fn renewing(&self) -> bool {
        matches!(self.operation, LeaseOperation::Renew)
    }
    fn releasing(&self) -> bool {
        matches!(self.operation, LeaseOperation::Release)
    }
}
pub(super) const fn flight_bytes() -> usize {
    std::mem::size_of::<Flight>()
}
fn next_lease_action(
    ledger: &LeaseLedger,
    live_renewal: bool,
    at: Instant,
) -> Option<(LeaseIdentity, bool)> {
    let release = ledger
        .records
        .iter()
        .flatten()
        .find(|record| {
            record.lease.is_some()
                && (record.role == LeaseRole::Retiring || !record.valid)
                && !record.release_pending
                && at >= record.next_release
        })
        .and_then(LeaseRecord::identity)
        .map(|target| (target, false));
    release.or_else(|| {
        if live_renewal {
            return None;
        }
        ledger
            .records
            .iter()
            .flatten()
            .filter(|record| {
                record.valid
                    && !record.release_pending
                    && !record.renewal_pending
                    && at >= record.next_renew
                    && at < record.deadline
            })
            .min_by_key(|record| record.deadline)
            .and_then(LeaseRecord::identity)
            .map(|target| (target, true))
    })
}
#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    reason = "explicit-now fixed lease decision fixture"
)]
mod lease_decision_tests {
    use super::*;
    #[test]
    fn expired_record_retires_new_correlation_without_refunding_ordinary_credit() {
        let at = Instant::now();
        let key = crate::ViewKey {
            session: crate::SessionId([1; 16]),
            design: 1,
            generation: 0,
            epoch: 0,
            revision: 0,
        };
        let mut record = super::super::fixture_record(crate::response::Lease {
            lease: crate::LeaseId(7),
            key,
            idle_ms: 2000,
        });
        record.valid = false;
        let target = record.identity().unwrap();
        let budget = Budget::new(4096);
        let mut active = BTreeMap::from([(
            RequestId(9),
            Flight {
                cancelled: Arc::new(AtomicBool::new(false)),
                cancel_sent: false,
                deadline: at,
                started: at,
                credit: Arc::new(budget.reserve(256).unwrap()),
                audience: Audience::Worker,
                control: false,
                deadline_kind: DeadlineKind::Display,
                operation: LeaseOperation::Renew,
                key: Some(key),
                scope: RequestScope::Lease(target),
            },
        )]);
        expire_record(&mut record, &mut active);
        let retained = active.get(&RequestId(9)).unwrap();
        assert!(matches!(retained.deadline_kind, DeadlineKind::Retired));
        assert!(matches!(retained.scope, RequestScope::Lease(identity) if identity == target));
        assert_eq!(retained.key, Some(key));
        assert_eq!(budget.used(), 256);
        active.clear();
        assert_eq!(budget.used(), 0);
    }
    #[test]
    fn earliest_deadline_and_stable_slot_order_respect_retained_renewals() {
        let at = Instant::now();
        let key = crate::ViewKey {
            session: crate::SessionId([1; 16]),
            design: 1,
            generation: 0,
            epoch: 0,
            revision: 0,
        };
        let mut a = super::super::fixture_record(crate::response::Lease {
            lease: crate::LeaseId(7),
            key,
            idle_ms: 2000,
        });
        let mut b = super::super::fixture_record(crate::response::Lease {
            lease: crate::LeaseId(8),
            key,
            idle_ms: 2000,
        });
        a.next_renew = at;
        b.next_renew = at;
        a.deadline = at + Duration::from_secs(2);
        b.deadline = at + Duration::from_secs(1);
        let mut ledger = LeaseLedger {
            records: [Some(a), Some(b)],
        };
        assert_eq!(
            next_lease_action(&ledger, false, at).unwrap().0.lease,
            crate::LeaseId(8)
        );
        ledger.records[0].as_mut().unwrap().deadline = at + Duration::from_secs(1);
        assert_eq!(
            next_lease_action(&ledger, false, at).unwrap().0.lease,
            crate::LeaseId(7)
        );
        assert!(next_lease_action(&ledger, true, at).is_none());
        ledger.records[0].as_mut().unwrap().renewal_pending = true;
        assert_eq!(
            next_lease_action(&ledger, false, at).unwrap().0.lease,
            crate::LeaseId(8)
        );
        ledger.records[0].as_mut().unwrap().renewal_pending = false;
        ledger.records[0].as_mut().unwrap().role = LeaseRole::Retiring;
        ledger.records[0].as_mut().unwrap().next_release = at + Duration::from_secs(1);
        assert_eq!(
            next_lease_action(&ledger, false, at).unwrap(),
            (
                ledger.records[0].as_ref().unwrap().identity().unwrap(),
                true
            )
        );
        assert_eq!(
            next_lease_action(&ledger, false, at + Duration::from_secs(1)).unwrap(),
            (
                ledger.records[0].as_ref().unwrap().identity().unwrap(),
                false
            )
        );
    }
}
fn expire_record(record: &mut LeaseRecord, active: &mut BTreeMap<RequestId, Flight>) {
    record.valid = false;
    if let Some(target) = record.identity() {
        retire_lease(target, active);
    }
}
fn retire_lease(target: LeaseIdentity, active: &mut BTreeMap<RequestId, Flight>) {
    for flight in active.values_mut() {
        let matches = match flight.scope {
            RequestScope::Display(view) => target.lease == view.lease && target.key == view.key,
            RequestScope::Lease(scope) => target == scope,
            _ => false,
        };
        if matches && !flight.releasing() {
            if flight.renewing() {
                flight.deadline_kind = DeadlineKind::Retired;
                flight.cancel_sent = true;
            } else {
                flight.cancelled.store(true, Ordering::Release);
            }
        }
    }
}
struct Output {
    bytes: Vec<u8>,
    sent: usize,
    _credit: Arc<Credit>,
}
fn unavailable(message: impl std::fmt::Display) -> ViewError {
    ViewError::new(ErrorKind::Unavailable, message.to_string())
}
fn nonblocking(fd: &impl AsFd) -> Result<(), ViewError> {
    let flags = fcntl_getfl(fd).map_err(unavailable)?;
    fcntl_setfl(fd, flags | OFlags::NONBLOCK).map_err(unavailable)
}
pub(super) fn run(
    target: &LocalTarget,
    limits: Limits,
    budget: &Arc<Budget>,
    connection: u64,
    shared: &Arc<Shared>,
    events: &SyncSender<ClientEvent>,
) {
    let result = (|| {
        let child = Command::new(&target.executable)
            .arg("rpc-proxy")
            .arg("--")
            .arg(&target.run)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|e| unavailable(format!("cannot spawn local rpc-proxy: {e}")))?;
        let mut process = Process(child);
        let input = process
            .0
            .stdin
            .take()
            .ok_or_else(|| unavailable("local rpc-proxy stdin unavailable"))?;
        let output = process
            .0
            .stdout
            .take()
            .ok_or_else(|| unavailable("local rpc-proxy stdout unavailable"))?;
        nonblocking(&input)?;
        nonblocking(&output)?;
        service(input, output, limits, budget, connection, shared, events)
    })();
    if !shared.stop.load(Ordering::Acquire) {
        let error = result
            .err()
            .unwrap_or_else(|| unavailable("local rpc-proxy closed stdout"));
        report_terminal(shared, events, connection, error);
    }
}
pub(super) fn report_terminal(
    shared: &Shared,
    events: &SyncSender<ClientEvent>,
    connection: u64,
    error: ViewError,
) {
    if !shared.stop.load(Ordering::Acquire) {
        let mut event = ClientEvent::Disconnected(terminal_error(error, shared, connection));
        loop {
            match queue_event(events, event, shared.wake.as_ref()) {
                Ok(()) | Err(TrySendError::Disconnected(_)) => break,
                Err(TrySendError::Full(e)) => {
                    event = e;
                    if shared.stop.load(Ordering::Acquire) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
        }
    }
}
pub(super) fn control_allowance(limits: &Limits) -> Result<u64, ViewError> {
    limits
        .string_bytes
        .checked_mul(12)
        .and_then(|n| n.checked_add(2048))
        .and_then(|n| n.checked_mul(16))
        .and_then(|n| n.checked_add(12_288))
        .ok_or_else(|| unavailable("control byte allowance overflow"))
}

pub(super) fn command_response_allowance(limits: &Limits) -> Result<u64, ViewError> {
    limits
        .json_bytes
        .checked_mul(6)
        .and_then(|n| {
            n.checked_add(
                crate::cache::encoded_owner_bytes::<crate::response::RawCommandResponse>() as u64,
            )
        })
        .and_then(|n| n.checked_add(4096))
        .ok_or_else(|| unavailable("command response allowance overflow"))
}

pub(super) fn lease_response_allowance(limits: &Limits) -> Result<u64, ViewError> {
    limits
        .json_bytes
        .checked_mul(16)
        .and_then(|n| n.checked_add(4096 + 4096))
        .ok_or_else(|| unavailable("lease response allowance overflow"))
}

/// The sole transport loop. Generic descriptor streams allow stalled-peer tests
/// without adding a second reader or a per-request thread.
#[allow(
    clippy::too_many_lines,
    reason = "one transport loop keeps nonblocking descriptor ownership, admission and partial output state together"
)]
pub(super) fn service<I: Write + AsFd, O: Read + AsFd>(
    mut input: I,
    mut output: O,
    mut limits: Limits,
    budget: &Arc<Budget>,
    connection: u64,
    shared: &Shared,
    events: &SyncSender<ClientEvent>,
) -> Result<(), ViewError> {
    let wake = shared
        .worker_wake
        .as_ref()
        .ok_or_else(|| unavailable("worker notification socket unavailable"))?;
    // One reserved control path includes worst-case escaped typed errors, decode
    // storage, the command, and partial write storage. Ordinary work cannot spend it.
    let control_bytes = control_allowance(&limits)?;
    let control_budget = budget.partition(control_bytes)?;
    let mut decoder = ResponseDecoder::with_budget(limits.clone(), budget.clone());
    let mut active = BTreeMap::<RequestId, Flight>::new();
    let mut writes = VecDeque::<Output>::new();
    let hello = Request::Hello(Hello {
        version: Version::CURRENT,
    });
    let hello_command = internal_command(RequestId(1), &hello, connection, &limits, budget)?;
    enqueue(
        hello_command,
        false,
        false,
        &limits,
        &mut decoder,
        &mut active,
        &mut writes,
    )?;
    let mut ready = false;
    let mut staged = VecDeque::<ClientEvent>::new();
    let mut bytes = [0; 8192];
    while !shared.stop.load(Ordering::Acquire) {
        let at = Instant::now();
        let mut lease_expired = false;
        {
            let mut ledger = shared
                .leases
                .lock()
                .map_err(|_| unavailable("client lease state poisoned"))?;
            for (slot, record) in ledger.records.iter_mut().enumerate() {
                let Some(record) = record else {
                    continue;
                };
                if shared.signals[slot].retire.load(Ordering::Acquire) == record.acquisition
                    || (record.role == LeaseRole::Held
                        && record.acquisition_cancelled.load(Ordering::Acquire))
                {
                    record.role = LeaseRole::Retiring;
                }
                let renewal_timeout = active.values().any(|flight| flight.renewing() && !matches!(flight.deadline_kind, DeadlineKind::Retired) && matches!(flight.scope, RequestScope::Lease(target) if Some(target) == record.identity()) && at >= flight.deadline);
                if at >= record.deadline || renewal_timeout {
                    lease_expired |= record.valid;
                    expire_record(record, &mut active);
                    let _ = shared.live_renewal.compare_exchange(
                        record.acquisition,
                        0,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    );
                }
                shared.signals[slot].publish(record, shared.started);
            }
        }
        if lease_expired && let Some(wake) = &shared.wake {
            wake();
        }
        if !ready && active.values().any(|flight| at >= flight.deadline) {
            return Err(ViewError::new(
                ErrorKind::Cancelled,
                "local handshake deadline expired",
            ));
        }
        for flight in active.values_mut() {
            if ready && flight.internal() && flight.deadline_kind.soft() && at >= flight.deadline {
                // Keep correlation and admission until a late reply, but never close engine transport.
                flight.deadline_kind = DeadlineKind::Retired;
                flight.cancel_sent = true;
            }
        }
        while let Some(event) = staged.pop_front() {
            match queue_event(events, event, shared.wake.as_ref()) {
                Ok(()) => (),
                Err(TrySendError::Full(e)) => {
                    staged.push_front(e);
                    break;
                }
                Err(TrySendError::Disconnected(_)) => return Ok(()),
            }
        }
        if ready {
            // ID allocation and queue insertion share a short lock. A control
            // request is allocated only after every older queued request is taken.
            let commands = if let Ok(mut queue) = shared.queue.try_lock() {
                std::mem::take(&mut queue.commands)
            } else {
                VecDeque::new()
            };
            for command in commands {
                enqueue(
                    command,
                    false,
                    false,
                    &limits,
                    &mut decoder,
                    &mut active,
                    &mut writes,
                )?;
            }
            let control_busy = active.values().any(|f| f.control);
            {
                let cancel = active
                    .iter()
                    .find(|(_, f)| {
                        !control_busy
                            && !f.control
                            && !f.renewing()
                            && !f.releasing()
                            && !matches!(f.scope, RequestScope::Acquire(_))
                            && !f.cancel_sent
                            && (f.cancelled.load(Ordering::Acquire)
                                || (f.deadline_kind.soft() && Instant::now() >= f.deadline))
                    })
                    .map(|(id, _)| *id);
                let action = if cancel.is_none()
                    && (active.values().filter(|f| !f.control).count() as u64)
                        < limits.requests_per_client
                {
                    let ledger = shared
                        .leases
                        .lock()
                        .map_err(|_| unavailable("client lease state poisoned"))?;
                    next_lease_action(
                        &ledger,
                        shared.live_renewal.load(Ordering::Acquire) != 0
                            || active.values().any(|flight| {
                                flight.renewing()
                                    && !matches!(flight.deadline_kind, DeadlineKind::Retired)
                            }),
                        at,
                    )
                } else {
                    None
                };
                if (cancel.is_some() || action.is_some())
                    && let Ok(mut queue) = shared.queue.try_lock()
                    && queue.commands.is_empty()
                {
                    let funding = if action.is_some() {
                        shared
                            .lease_budget
                            .try_lock()
                            .map_err(|_| unavailable("lease lane is busy"))
                            .and_then(|lane| match lane.as_ref() {
                                Some(lane) => {
                                    lane.partition_accounted(lease_response_allowance(&limits)?)
                                }
                                None => budget.partition(control_bytes),
                            })
                    } else {
                        Ok(control_budget.clone())
                    };
                    match funding {
                        Ok(funding) => {
                            let id = RequestId(queue.next);
                            let request = if let Some(target) = cancel {
                                if active.get(&target).is_some_and(|flight| {
                                    matches!(flight.deadline_kind, DeadlineKind::Engine)
                                }) {
                                    Request::CancelCommand(CancelQuery { request: target })
                                } else {
                                    Request::CancelQuery(CancelQuery { request: target })
                                }
                            } else if let Some((target, renewal)) = action {
                                if renewal {
                                    Request::RenewLease(RenewLease {
                                        lease: target.lease,
                                        key: target.key,
                                    })
                                } else {
                                    Request::ReleaseLease(ReleaseLease {
                                        lease: target.lease,
                                        key: target.key,
                                    })
                                }
                            } else {
                                return Err(unavailable("missing internal request"));
                            };
                            let mut command =
                                internal_command(id, &request, connection, &limits, &funding)?;
                            queue.next = queue
                                .next
                                .checked_add(1)
                                .ok_or_else(|| unavailable("request IDs exhausted"))?;
                            if let Some(target) = cancel
                                && let Some(f) = active.get_mut(&target)
                            {
                                f.cancel_sent = true;
                            }
                            if let Some((target, renewal)) = action {
                                command.scope = RequestScope::Lease(target);
                                if let Some(record) = shared
                                    .leases
                                    .lock()
                                    .map_err(|_| unavailable("client lease state poisoned"))?
                                    .target_mut(target)
                                {
                                    if renewal {
                                        record.renewal_pending = true;
                                        shared
                                            .live_renewal
                                            .store(target.acquisition, Ordering::Release);
                                    } else {
                                        record.release_pending = true;
                                    }
                                }
                                shared.internal_ordinary.fetch_add(1, Ordering::AcqRel);
                            }
                            enqueue(
                                command,
                                true,
                                action.is_some_and(|(_, renewal)| renewal),
                                &limits,
                                &mut decoder,
                                &mut active,
                                &mut writes,
                            )?;
                        }
                        Err(error)
                            if action.is_some() && error.kind == ErrorKind::ResourceExhausted => {}
                        Err(error) => return Err(error),
                    }
                }
            }
        }
        let output_events = if staged.is_empty() {
            PollFlags::IN
        } else {
            PollFlags::empty()
        };
        let input_events = if writes.is_empty() {
            PollFlags::empty()
        } else {
            PollFlags::OUT
        };
        let (read_ready, write_ready) = {
            let mut fds = [
                PollFd::new(&wake.receiver, PollFlags::IN),
                PollFd::new(&output, output_events),
                PollFd::new(&input, input_events),
            ];
            let timeout = rustix::event::Timespec::try_from(Duration::from_millis(
                limits.refresh_ms.min(limits.query_soft_deadline_ms),
            ))
            .map_err(unavailable)?;
            let output_active = !output_events.is_empty();
            let input_active = !input_events.is_empty();
            if !output_active && input_active {
                fds.swap(1, 2);
            }
            let count = 1 + usize::from(output_active) + usize::from(input_active);
            let monitored = &mut fds[..count];
            #[cfg(test)]
            shared.polling.store(true, Ordering::Release);
            #[cfg(test)]
            shared.polls.fetch_add(1, Ordering::AcqRel);
            let polled = poll(monitored, Some(&timeout));
            #[cfg(test)]
            shared.polling.store(false, Ordering::Release);
            match polled {
                Ok(_) => (),
                Err(e) if e == rustix::io::Errno::INTR => continue,
                Err(e) => return Err(unavailable(e)),
            }
            if fds[0]
                .revents()
                .intersects(PollFlags::IN | PollFlags::HUP | PollFlags::ERR)
            {
                let mut token = [0_u8; 1];
                for _ in 0..64 {
                    match wake.receiver.recv(&mut token) {
                        Ok(_) => {}
                        Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                        Err(_) => break,
                    }
                }
            }
            let output_ready = if output_active {
                fds[1].revents()
            } else {
                PollFlags::empty()
            };
            let input_ready = if input_active {
                fds[if output_active { 2 } else { 1 }].revents()
            } else {
                PollFlags::empty()
            };
            (output_ready, input_ready)
        };
        if write_ready.intersects(PollFlags::OUT | PollFlags::HUP | PollFlags::ERR)
            && let Some(front) = writes.front_mut()
        {
            match input.write(&front.bytes[front.sent..]) {
                Ok(0) => return Err(unavailable("local rpc-proxy closed stdin")),
                Ok(n) => {
                    #[cfg(feature = "review-metrics")]
                    super::review_add(
                        &shared.review.stream_written_bytes,
                        u64::try_from(n).unwrap_or(u64::MAX),
                    );
                    front.sent += n;
                    if front.sent == front.bytes.len() {
                        writes.pop_front();
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => (),
                Err(e) => return Err(unavailable(e)),
            }
        }
        if staged.is_empty()
            && read_ready.intersects(PollFlags::IN | PollFlags::HUP | PollFlags::ERR)
        {
            match output.read(&mut bytes) {
                Ok(0) => {
                    decoder.finish()?;
                    return Err(unavailable("local rpc-proxy closed stdout"));
                }
                Ok(n) => {
                    #[cfg(feature = "review-metrics")]
                    super::review_add(
                        &shared.review.stream_read_bytes,
                        u64::try_from(n).unwrap_or(u64::MAX),
                    );
                    let responses = feed_with_review(&mut decoder, &bytes[..n], shared);
                    for (id, mut reply) in responses? {
                        let mut flight = active
                            .remove(&id)
                            .ok_or_else(|| unavailable("completed request was not active"))?;
                        let completed_at = Instant::now();
                        {
                            let mut ledger = shared
                                .leases
                                .lock()
                                .map_err(|_| unavailable("client lease state poisoned"))?;
                            if let RequestScope::Acquire(acquisition) = flight.scope {
                                for slot in &mut ledger.records {
                                    if slot
                                        .as_ref()
                                        .is_some_and(|record| record.acquisition == acquisition)
                                    {
                                        if let Ok(ViewReply::Lease(value)) = &reply {
                                            let deadline = flight
                                                .started
                                                .checked_add(Duration::from_millis(value.idle_ms))
                                                .ok_or_else(|| {
                                                    unavailable("lease deadline overflow")
                                                })?;
                                            let valid = completed_at < deadline
                                                && completed_at < flight.deadline
                                                && !flight.cancelled.load(Ordering::Acquire);
                                            *slot = Some(LeaseRecord {
                                                acquisition,
                                                lease: Some((**value).clone()),
                                                role: if valid {
                                                    LeaseRole::Held
                                                } else {
                                                    LeaseRole::Retiring
                                                },
                                                valid,
                                                deadline,
                                                next_renew: flight.started
                                                    + Duration::from_millis(limits.lease_renew_ms),
                                                next_release: completed_at,
                                                release_pending: false,
                                                renewal_pending: false,
                                                acquisition_cancelled: flight.cancelled.clone(),
                                            });
                                        } else {
                                            *slot = None;
                                        }
                                        break;
                                    }
                                }
                            }
                            if let RequestScope::Lease(target) = flight.scope {
                                if flight.renewing() && completed_at >= flight.deadline {
                                    if let Some(record) = ledger.target_mut(target) {
                                        expire_record(record, &mut active);
                                    }
                                    flight.deadline_kind = DeadlineKind::Retired;
                                }
                                if flight.renewing() {
                                    let _ = shared.live_renewal.compare_exchange(
                                        target.acquisition,
                                        0,
                                        Ordering::AcqRel,
                                        Ordering::Acquire,
                                    );
                                }
                                let remote_absent = reply
                                    .as_ref()
                                    .is_err_and(|error| error.kind == ErrorKind::LeaseExpired);
                                if (flight.releasing() && reply.is_ok()) || remote_absent {
                                    retire_lease(target, &mut active);
                                    let _ = shared.live_renewal.compare_exchange(
                                        target.acquisition,
                                        0,
                                        Ordering::AcqRel,
                                        Ordering::Acquire,
                                    );
                                    ledger.remove(target);
                                } else if let Some(record) = ledger.target_mut(target) {
                                    if flight.renewing() {
                                        record.renewal_pending = false;
                                    }
                                    if flight.renewing()
                                        && !matches!(flight.deadline_kind, DeadlineKind::Retired)
                                        && record.valid
                                    {
                                        match &reply {
                                            Ok(ViewReply::Unit(_)) => {
                                                if let Some(lease) = &record.lease {
                                                    record.deadline = flight
                                                        .started
                                                        .checked_add(Duration::from_millis(
                                                            lease.idle_ms,
                                                        ))
                                                        .ok_or_else(|| {
                                                            unavailable("lease deadline overflow")
                                                        })?;
                                                    record.next_renew = flight.started
                                                        + Duration::from_millis(
                                                            limits.lease_renew_ms,
                                                        );
                                                }
                                            }
                                            Err(error)
                                                if matches!(
                                                    error.kind,
                                                    ErrorKind::Busy | ErrorKind::ResourceExhausted
                                                ) =>
                                            {
                                                let retry = error
                                                    .retry
                                                    .as_ref()
                                                    .and_then(|retry| retry.after_ms)
                                                    .unwrap_or(
                                                        limits
                                                            .refresh_ms
                                                            .min(limits.lease_renew_ms),
                                                    );
                                                record.next_renew =
                                                    completed_at + Duration::from_millis(retry);
                                            }
                                            Err(_) => record.valid = false,
                                            _ => (),
                                        }
                                    }
                                    if flight.releasing() {
                                        record.release_pending = false;
                                        let retry = reply
                                            .as_ref()
                                            .err()
                                            .and_then(|error| error.retry.as_ref())
                                            .and_then(|retry| retry.after_ms)
                                            .unwrap_or(
                                                limits.refresh_ms.min(limits.lease_renew_ms),
                                            );
                                        record.next_release =
                                            completed_at + Duration::from_millis(retry);
                                    }
                                }
                            }
                            if reply
                                .as_ref()
                                .is_err_and(|error| error.kind == ErrorKind::LeaseExpired)
                                && let RequestScope::Display(view) = flight.scope
                                && let Some(target) = ledger
                                    .records
                                    .iter()
                                    .flatten()
                                    .find(|record| {
                                        record.lease.as_ref().is_some_and(|lease| {
                                            lease.lease == view.lease && lease.key == view.key
                                        })
                                    })
                                    .and_then(LeaseRecord::identity)
                            {
                                retire_lease(target, &mut active);
                                let _ = shared.live_renewal.compare_exchange(
                                    target.acquisition,
                                    0,
                                    Ordering::AcqRel,
                                    Ordering::Acquire,
                                );
                                ledger.remove(target);
                            }
                            for (slot, record) in ledger.records.iter().enumerate() {
                                if let Some(record) = record {
                                    shared.signals[slot].publish(record, shared.started);
                                } else {
                                    shared.signals[slot].incarnation.store(0, Ordering::Release);
                                }
                            }
                        }
                        if (flight.renewing() || flight.releasing())
                            && let Some(wake) = &shared.wake
                        {
                            wake();
                        }
                        if flight.internal() && !flight.control && ready {
                            shared.internal_ordinary.fetch_sub(1, Ordering::AcqRel);
                        }
                        if (flight.deadline_kind.soft()
                            || (matches!(flight.deadline_kind, DeadlineKind::Retired)
                                && !flight.internal()))
                            && reply.is_ok()
                            && Instant::now() >= flight.deadline
                        {
                            let mut error = ViewError::new(
                                ErrorKind::Cancelled,
                                "local query deadline expired",
                            );
                            if let Some(key) = flight.key {
                                error = error.with_key(key);
                            }
                            reply = Err(ReplyHandle::prepaid(
                                error,
                                flight.credit.clone(),
                                Stamp {
                                    connection,
                                    generation: 0,
                                    request: id.0,
                                },
                            ));
                        }
                        if let Ok(ViewReply::Hello(hello)) = &reply {
                            limits.negotiate(&hello.limits)?;
                            ready = true;
                        }
                        if (!matches!(flight.deadline_kind, DeadlineKind::Retired)
                            || !flight.internal())
                            && (matches!(flight.audience, Audience::Caller) || reply.is_err())
                        {
                            staged.push_back(ClientEvent::Response { request: id, reply });
                        }
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => (),
                Err(e) => return Err(unavailable(e)),
            }
        }
    }
    Ok(())
}
#[allow(
    clippy::too_many_arguments,
    reason = "admission transfers one request between the existing decoder, flight registry and output owners"
)]
fn enqueue(
    command: ClientCommand,
    internal: bool,
    renew: bool,
    limits: &Limits,
    decoder: &mut ResponseDecoder,
    active: &mut BTreeMap<RequestId, Flight>,
    writes: &mut VecDeque<Output>,
) -> Result<(), ViewError> {
    let credit = Arc::new(command.credit);
    // Error paths destroy moved wire backing before its admission guard.
    let bytes = command.wire;
    let release = matches!(command.expectation, Expectation::ReleaseLease(_));
    let renew = renew || matches!(command.expectation, Expectation::RenewLease(_));
    let control = matches!(
        command.expectation,
        Expectation::CancelQuery | Expectation::CancelCommand
    );
    let engine_command = matches!(command.expectation, Expectation::CommandRequest(_));
    let deadline_kind = if engine_command {
        DeadlineKind::Engine
    } else if !release
        && matches!(
            command.scope,
            RequestScope::Display(_) | RequestScope::Lease(_)
        )
    {
        DeadlineKind::Display
    } else {
        DeadlineKind::Session
    };
    let key = command.expectation.key();
    decoder.register(
        command.id,
        command.expectation,
        command.stamp,
        command.response_budget,
    )?;
    let started = command.started;
    active.insert(
        command.id,
        Flight {
            cancelled: command.cancelled,
            cancel_sent: false,
            deadline: started + Duration::from_millis(limits.query_soft_deadline_ms),
            started,
            credit: credit.clone(),
            audience: if internal {
                Audience::Worker
            } else {
                Audience::Caller
            },
            control,
            deadline_kind,
            operation: if renew {
                LeaseOperation::Renew
            } else if release {
                LeaseOperation::Release
            } else {
                LeaseOperation::None
            },
            key,
            scope: command.scope,
        },
    );
    writes.push_back(Output {
        bytes,
        sent: 0,
        _credit: credit,
    });
    Ok(())
}
fn internal_command(
    id: RequestId,
    request: &Request,
    connection: u64,
    limits: &Limits,
    budget: &Arc<Budget>,
) -> Result<ClientCommand, ViewError> {
    let credit = budget.reserve(4096)?;
    let wire = encode_request(id, request, limits)?;
    Ok(ClientCommand {
        id,
        expectation: Expectation::from_request(request),
        wire,
        response_budget: Some(budget.clone()),
        stamp: Stamp {
            connection,
            generation: 0,
            request: id.0,
        },
        cancelled: Arc::new(AtomicBool::new(false)),
        credit,
        scope: RequestScope::Session,
        started: Instant::now(),
    })
}
/// Shared production command envelope; decimal formatting uses only stack state.
pub(super) fn write_command_envelope<W: Write>(
    writer: &mut W,
    id: RequestId,
    fields: impl FnOnce(&mut W) -> io::Result<()>,
) -> io::Result<()> {
    write!(
        writer,
        "{{\"jsonrpc\":\"2.0\",\"id\":\"{}\",\"method\":\"command_request\",\"params\":",
        id.0
    )?;
    fields(writer)?;
    writer.write_all(b"}")
}
pub(super) fn encode_request(
    id: RequestId,
    request: &Request,
    limits: &Limits,
) -> Result<Vec<u8>, ViewError> {
    #[derive(Serialize)]
    struct Envelope<'a, T> {
        jsonrpc: &'static str,
        id: String,
        method: &'static str,
        params: &'a T,
    }
    macro_rules! encode {
        ($method:literal,$params:expr) => {
            serde_json::to_vec(&Envelope {
                jsonrpc: "2.0",
                id: id.0.to_string(),
                method: $method,
                params: $params,
            })
        };
    }
    let payload = match request {
        Request::Hello(q) => encode!("hello", q),
        Request::SessionStatus(q) => encode!("session_status", q),
        Request::RegistryList(q) => encode!("registry_list", q),
        Request::ObservationsQuery(q) => encode!("observations_query", q),
        Request::RegistryDescribe(q) => encode!("registry_describe", q),
        Request::CancelCommand(q) => encode!("cancel_command", q),
        Request::AcquireLatest(q) => encode!("acquire_latest", q),
        Request::RenewLease(q) => encode!("renew_lease", q),
        Request::ReleaseLease(q) => encode!("release_lease", q),
        Request::TileQuery(q) => encode!("tile_query", q),
        Request::PropertiesQuery(q) => encode!("properties_query", q),
        Request::HierarchyQuery(q) => encode!("hierarchy_query", q),
        Request::SearchQuery(q) => encode!("search_query", q),
        Request::NetQuery(q) => encode!("net_query", q),
        Request::TimingQuery(q) => encode!("timing_query", q),
        Request::HistoryQuery(q) => encode!("history_query", q),
        Request::CommandRequest(q) => {
            let mut payload = Vec::new();
            write_command_envelope(&mut payload, id, |writer| {
                serde_json::to_writer(writer, q).map_err(io::Error::other)
            })
            .map_err(unavailable)?;
            Ok(payload)
        }
        Request::Undo(q) => encode!("undo", q),
        Request::Redo(q) => encode!("redo", q),
        Request::CancelQuery(q) => encode!("cancel_query", q),
    }
    .map_err(unavailable)?;
    encode_frame(
        &Frame {
            kind: FrameKind::Json,
            request_id: id.0,
            payload,
        },
        limits,
    )
}
