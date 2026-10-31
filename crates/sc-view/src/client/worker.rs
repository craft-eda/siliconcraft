use super::{
    ClientEvent, Command as ClientCommand, LocalTarget, Shared, ViewReply,
    decode::{Expectation, ResponseDecoder},
    terminal_error,
};
use crate::{
    RequestId,
    cache::{Budget, Credit, ReplyHandle, Stamp},
    error::{ErrorKind, ViewError},
    frame::{Frame, FrameKind, encode_frame},
    limits::Limits,
    request::{CancelQuery, Hello, RenewLease, Request, Version},
    response::Lease,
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
    #[test]
    fn client_drop_is_nonblocking_and_completion_waits_until_proxy_is_reaped() {
        let (mut client, _events) = crate::client::tests::fixture(Limits::default());
        let shared = client.shared.clone();
        let (started_tx, started) = std::sync::mpsc::sync_channel(1);
        let (stopped_tx, stopped) = std::sync::mpsc::sync_channel(1);
        let (release_tx, release) = std::sync::mpsc::sync_channel(1);
        let (reaped_tx, reaped) = std::sync::mpsc::sync_channel(1);
        client.worker = Some(std::thread::spawn(move || {
            let process = Process(Command::new("/bin/sleep").arg("60").spawn().unwrap());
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
            !Command::new("/bin/kill")
                .args(["-0", &pid.to_string()])
                .stderr(Stdio::null())
                .status()
                .unwrap()
                .success(),
            "owned proxy child survives completion"
        );
    }
    #[test]
    fn completion_preserves_worker_panic_after_owned_proxy_cleanup() {
        let (mut client, _events) = crate::client::tests::fixture(Limits::default());
        let (started_tx, started) = std::sync::mpsc::sync_channel(1);
        client.worker = Some(std::thread::spawn(move || {
            let process = Process(Command::new("/bin/sleep").arg("60").spawn().unwrap());
            started_tx.send(process.0.id()).unwrap();
            panic!("proxy worker panic");
        }));
        let pid = started.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(
            client.take_shutdown().unwrap().finish(),
            Err("local client worker panicked".into())
        );
        assert!(
            !Command::new("/bin/kill")
                .args(["-0", &pid.to_string()])
                .stderr(Stdio::null())
                .status()
                .unwrap()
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
    renew: Option<Lease>,
    release: bool,
    key: Option<crate::ViewKey>,
}
impl Flight {
    fn internal(&self) -> bool {
        matches!(self.audience, Audience::Worker)
    }
}
fn expire_display(
    lease: &mut Option<(Lease, Instant)>,
    active: &mut BTreeMap<RequestId, Flight>,
    shared: &Shared,
) {
    if let Some((expired, _)) = lease.take() {
        shared
            .expired_lease
            .store(expired.lease.0, Ordering::Release);
        for flight in active.values_mut() {
            if matches!(flight.deadline_kind, DeadlineKind::Display) {
                if flight.renew.is_some() {
                    flight.deadline_kind = DeadlineKind::Retired;
                    flight.cancel_sent = true;
                } else {
                    flight.cancelled.store(true, Ordering::Release);
                }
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
        let mut event = ClientEvent::Disconnected(terminal_error(error, shared, connection));
        loop {
            match events.try_send(event) {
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
    // One reserved control path includes worst-case escaped typed errors, decode
    // storage, the command, and partial write storage. Ordinary work cannot spend it.
    let control_bytes = limits
        .string_bytes
        .checked_mul(12)
        .and_then(|n| n.checked_add(2048))
        .and_then(|n| n.checked_mul(16))
        .and_then(|n| n.checked_add(12_288))
        .ok_or_else(|| unavailable("control byte allowance overflow"))?;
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
        None,
        &limits,
        &mut decoder,
        &mut active,
        &mut writes,
    )?;
    let mut ready = false;
    let mut lease: Option<(Lease, Instant)> = None;
    let mut staged = VecDeque::<ClientEvent>::new();
    let mut bytes = [0; 8192];
    while !shared.stop.load(Ordering::Acquire) {
        let at = Instant::now();
        let expired = lease.is_some()
            && shared.started.elapsed().as_millis()
                >= u128::from(shared.renewed_until.load(Ordering::Acquire));
        let renewal_timeout = active.values().any(|flight| {
            flight.internal()
                && flight.renew.is_some()
                && !matches!(flight.deadline_kind, DeadlineKind::Retired)
                && at >= flight.deadline
        });
        if expired || renewal_timeout {
            expire_display(&mut lease, &mut active, shared);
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
            match events.try_send(event) {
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
                    None,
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
                            && !f.cancel_sent
                            && (f.cancelled.load(Ordering::Acquire)
                                || (f.deadline_kind.soft() && Instant::now() >= f.deadline))
                    })
                    .map(|(id, _)| *id);
                let renewal = if cancel.is_none()
                    && !shared.renewal_active.load(Ordering::Acquire)
                    && (active.values().filter(|f| !f.control).count() as u64)
                        < limits.requests_per_client
                {
                    lease
                        .as_ref()
                        .filter(|(_, next)| Instant::now() >= *next)
                        .map(|(lease, _)| lease.clone())
                } else {
                    None
                };
                if (cancel.is_some() || renewal.is_some())
                    && let Ok(mut queue) = shared.queue.try_lock()
                    && queue.commands.is_empty()
                {
                    let funding = if renewal.is_some() {
                        budget.partition(control_bytes)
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
                            } else if let Some(lease) = &renewal {
                                Request::RenewLease(RenewLease {
                                    lease: lease.lease,
                                    key: lease.key,
                                })
                            } else {
                                return Err(unavailable("missing internal request"));
                            };
                            let command =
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
                            if renewal.is_some() {
                                shared.renewal_active.store(true, Ordering::Release);
                            }
                            enqueue(
                                command,
                                true,
                                renewal,
                                &limits,
                                &mut decoder,
                                &mut active,
                                &mut writes,
                            )?;
                        }
                        Err(error)
                            if renewal.is_some() && error.kind == ErrorKind::ResourceExhausted => {}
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
                PollFd::new(&output, output_events),
                PollFd::new(&input, input_events),
            ];
            let timeout = rustix::event::Timespec::try_from(Duration::from_millis(
                limits.refresh_ms.min(limits.query_soft_deadline_ms),
            ))
            .map_err(unavailable)?;
            let monitored = if output_events.is_empty() {
                if input_events.is_empty() {
                    &mut fds[..0]
                } else {
                    &mut fds[1..]
                }
            } else if input_events.is_empty() {
                &mut fds[..1]
            } else {
                &mut fds[..]
            };
            match poll(monitored, Some(&timeout)) {
                Ok(_) => (),
                Err(e) if e == rustix::io::Errno::INTR => continue,
                Err(e) => return Err(unavailable(e)),
            }
            (fds[0].revents(), fds[1].revents())
        };
        if write_ready.intersects(PollFlags::OUT | PollFlags::HUP | PollFlags::ERR)
            && let Some(front) = writes.front_mut()
        {
            match input.write(&front.bytes[front.sent..]) {
                Ok(0) => return Err(unavailable("local rpc-proxy closed stdin")),
                Ok(n) => {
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
                    for (id, mut reply) in decoder.feed(&bytes[..n])? {
                        let flight = active
                            .remove(&id)
                            .ok_or_else(|| unavailable("completed request was not active"))?;
                        if flight.deadline_kind.soft()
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
                        if let Ok(ViewReply::Lease(value)) = &reply {
                            shared.expired_lease.store(0, Ordering::Release);
                            shared.renewed_until.store(
                                u64::try_from(
                                    flight
                                        .started
                                        .saturating_duration_since(shared.started)
                                        .as_millis(),
                                )
                                .unwrap_or(u64::MAX)
                                .saturating_add(value.idle_ms),
                                Ordering::Release,
                            );
                            shared.renewed_lease.store(value.lease.0, Ordering::Release);
                            lease = Some((
                                (**value).clone(),
                                flight.started + Duration::from_millis(limits.lease_renew_ms),
                            ));
                        }
                        if let Some(renewed) = flight.renew {
                            shared.renewal_active.store(false, Ordering::Release);
                            match &reply {
                                _ if matches!(flight.deadline_kind, DeadlineKind::Retired) => (),
                                Ok(ViewReply::Unit(_)) => {
                                    shared.renewed_until.store(
                                        u64::try_from(
                                            flight
                                                .started
                                                .saturating_duration_since(shared.started)
                                                .as_millis(),
                                        )
                                        .unwrap_or(u64::MAX)
                                        .saturating_add(renewed.idle_ms),
                                        Ordering::Release,
                                    );
                                    shared
                                        .renewed_lease
                                        .store(renewed.lease.0, Ordering::Release);
                                    lease = Some((
                                        renewed,
                                        flight.started
                                            + Duration::from_millis(limits.lease_renew_ms),
                                    ));
                                }
                                Err(error)
                                    if matches!(
                                        error.kind,
                                        ErrorKind::Busy | ErrorKind::ResourceExhausted
                                    ) =>
                                {
                                    let retry =
                                        error.retry.as_ref().and_then(|r| r.after_ms).unwrap_or(
                                            limits.refresh_ms.min(limits.lease_renew_ms),
                                        );
                                    lease = Some((
                                        renewed,
                                        Instant::now() + Duration::from_millis(retry),
                                    ));
                                }
                                Err(_) => {
                                    shared.renewed_lease.store(0, Ordering::Release);
                                    lease = None;
                                }
                                _ => (),
                            }
                        }
                        if flight.release && reply.is_ok() {
                            lease = None;
                            shared.renewed_lease.store(0, Ordering::Release);
                            shared.renewed_until.store(0, Ordering::Release);
                        }
                        if !matches!(flight.deadline_kind, DeadlineKind::Retired)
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
    renew: Option<Lease>,
    limits: &Limits,
    decoder: &mut ResponseDecoder,
    active: &mut BTreeMap<RequestId, Flight>,
    writes: &mut VecDeque<Output>,
) -> Result<(), ViewError> {
    let credit = Arc::new(command.credit);
    // Error paths destroy moved wire backing before its admission guard.
    let bytes = command.wire;
    let release = matches!(command.expectation, Expectation::ReleaseLease(_));
    let control = matches!(
        command.expectation,
        Expectation::CancelQuery | Expectation::CancelCommand
    );
    let engine_command = matches!(command.expectation, Expectation::CommandRequest(_));
    let deadline_kind = if engine_command {
        DeadlineKind::Engine
    } else if command.expectation.key().is_some()
        && !matches!(
            command.expectation,
            Expectation::Undo(_) | Expectation::Redo(_)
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
    let started = Instant::now();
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
            renew,
            release,
            key,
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
    })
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
        Request::CommandRequest(q) => encode!("command_request", q),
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
