//! Checkpoint publication and local protocol proxy. The read-only server dispatches requests.
use super::{
    PublicationKind, PublishOutcome, SystemClock, ViewCatalog, ViewConfig, ViewPublisher,
    discovery::{self, Publication},
    server::{ReadOnlyServer, ServerConfig, fresh_session},
};
use sc_api::diag::Diagnostic;
use sc_view::{
    SessionId,
    error::{ErrorKind, ViewError},
    frame::{Frame, FrameHeader, HEADER_BYTES, encode_frame},
    limits::Limits,
};
use std::{
    io::{Read, Write},
    os::fd::AsFd,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
};

#[derive(Debug)]
pub enum ServeError {
    Diagnostic(Diagnostic),
    View(ViewError),
}
impl From<Diagnostic> for ServeError {
    fn from(value: Diagnostic) -> Self {
        Self::Diagnostic(value)
    }
}
impl From<ViewError> for ServeError {
    fn from(value: ViewError) -> Self {
        Self::View(value)
    }
}
impl From<sc_db::checkpoint::CheckpointError> for ServeError {
    fn from(value: sc_db::checkpoint::CheckpointError) -> Self {
        Self::Diagnostic(value.into())
    }
}
impl std::fmt::Display for ServeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Diagnostic(d) => f.write_str(&d.message),
            Self::View(e) => e.fmt(f),
        }
    }
}
impl std::error::Error for ServeError {}
impl ServeError {
    #[must_use]
    pub fn diagnostic(self) -> Diagnostic {
        match self {
            Self::Diagnostic(d) => d,
            Self::View(e) => service_diagnostic(&e),
        }
    }
}
/// Preserve typed wire error details at a registered diagnostic boundary.
pub use super::service_diagnostic;

/// All policy is explicit. The CLI resolves and reports its published defaults.
pub struct ServeConfig {
    pub limits: Limits,
    pub publication: ViewConfig,
    pub server: ServerConfig,
    pub accounting_work: usize,
    pub timing: Option<super::timing_config::ResolvedTimingConfig>,
}
impl ServeConfig {
    /// Resolve the published service policy and report every omitted setting.
    /// # Errors
    /// Rejects invalid limits, zero polling and zero cancellation capacity.
    pub fn resolve(
        limits: sc_view::limits::LimitConfig,
        poll_ms: Option<u64>,
        cancel_requests: Option<usize>,
    ) -> Result<(Self, String), ViewError> {
        let resolved = limits.resolve()?;
        let mut notes = resolved.startup_note.into_iter().collect::<Vec<_>>();
        let poll_ms = poll_ms.unwrap_or_else(|| {
            notes.push("poll_ms=10".into());
            10
        });
        let cancel_requests = cancel_requests.unwrap_or_else(|| {
            notes.push("cancel_requests=1".into());
            1
        });
        if poll_ms == 0 || cancel_requests == 0 {
            return Err(discovery::error(
                ErrorKind::InvalidParams,
                "poll_ms and cancel_requests must be positive",
            ));
        }
        notes.push(
            "handoff_slots=2, anchors=4, accounting_work=100000, bootstrap_timeout_ms=5000".into(),
        );
        let metadata =
            super::metadata::FrozenMetadataPolicy::from_limits(&resolved.limits, 100_000)?;
        notes.push(format!(
            "complete_history_entries={}, history_label_bytes={}, history_total_bytes={}",
            metadata.entries(),
            metadata.label_bytes(),
            metadata.total_bytes()
        ));
        let poll_interval = std::time::Duration::from_millis(poll_ms);
        Ok((
            Self {
                limits: resolved.limits,
                publication: ViewConfig {
                    handoff_slots: 2,
                    anchors: 4,
                    poll_interval,
                },
                server: ServerConfig {
                    poll_interval,
                    cancel_requests,
                },
                accounting_work: 100_000,
                timing: None,
            },
            notes.join("; "),
        ))
    }
}

/// Owns checkpoint publication. Drop requests shutdown; `join` is explicit and off-producer.
pub struct CheckpointServer {
    session: SessionId,
    closed: Arc<AtomicBool>,
    server: Arc<ReadOnlyServer>,
    accept: Option<JoinHandle<()>>,
    publication: Option<Publication>,
    _publisher: Option<ViewPublisher>,
    writer: Option<crate::command_session::CommandSession>,
}
impl CheckpointServer {
    #[must_use]
    pub fn session(&self) -> SessionId {
        self.session
    }
    pub fn shutdown(&self) {
        if let Some(writer) = &self.writer {
            writer.shutdown();
        }
        self.closed.store(true, Ordering::Release);
        if let Some(accept) = &self.accept {
            accept.thread().unpark();
        }
        self.server.shutdown();
    }
    /// # Errors
    /// Reports an acceptor or server worker failure.
    pub fn join(mut self) -> Result<(), ViewError> {
        self.shutdown();
        let accept_failed = self
            .accept
            .take()
            .is_some_and(|thread| thread.join().is_err());
        let result = self.server.join();
        if let Some(writer) = self.writer.take() {
            writer.join()?;
        }
        self.publication.take();
        if accept_failed {
            return Err(discovery::error(
                ErrorKind::Internal,
                "socket acceptor failed",
            ));
        }
        result
    }
}
impl Drop for CheckpointServer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Load a real checkpoint by copy-then-map through the application extension registry.
/// The caller can pass the path from `store::resolve_step` for an aliased run step.
/// # Errors
/// Preserves registered checkpoint diagnostics, otherwise returns typed service failures.
pub fn serve_checkpoint(
    checkpoint: &Path,
    run: &Path,
    config: ServeConfig,
) -> Result<CheckpointServer, ServeError> {
    if config.accounting_work == 0 {
        return Err(
            discovery::error(ErrorKind::InvalidParams, "accounting_work must be positive").into(),
        );
    }
    let scratch = tempfile::tempdir().map_err(discovery::io_error)?;
    let reader = sc_db::checkpoint::Reader::open_copy(checkpoint, scratch.path())?;
    let mut db = sc_db::Db::from_checkpoint(&reader, &crate::sections::section_registry())?;
    db.configure_view_accounting(config.accounting_work);
    let session = fresh_session()?;
    let metadata =
        super::metadata::FrozenMetadataPolicy::from_limits(&config.limits, config.accounting_work)?;
    let (catalog, mut publisher) = ViewCatalog::new_with_metadata(
        &config.limits,
        config.publication,
        Arc::new(SystemClock::default()),
        metadata,
        config.timing.as_ref(),
    )?;
    let outcome = publisher.try_publish_metadata(&db, session, 1, PublicationKind::InputReset);
    if outcome != PublishOutcome::Queued {
        return Err(discovery::error(
            ErrorKind::ResourceExhausted,
            format!("checkpoint publication refused: {outcome:?}"),
        )
        .into());
    }
    catalog.synchronize();
    let server = Arc::new(ReadOnlyServer::with_timing(
        Arc::new(catalog),
        session,
        config.limits,
        config.server,
        config.timing.as_ref(),
    )?);
    let (mut publication, listener) = Publication::bind(run)?;
    publication.publish(session)?;
    let closed = Arc::new(AtomicBool::new(false));
    let stop = Arc::clone(&closed);
    let accepting = Arc::clone(&server);
    let accept = thread::Builder::new()
        .name("view-accept".into())
        .spawn(move || {
            while !stop.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = accepting.attach(stream);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::park_timeout(config.server.poll_interval);
                    }
                    Err(_) => break,
                }
            }
        })
        .map_err(discovery::io_error)?;
    Ok(CheckpointServer {
        session,
        closed,
        server,
        accept: Some(accept),
        publication: Some(publication),
        _publisher: Some(publisher),
        writer: None,
    })
}

/// Bootstrap real registry execution from one checked immutable source checkpoint.
/// A live command run must be explicitly claimed; checkpoint queries use a temporary store.
/// # Errors
/// Preserves loader, run ownership and Session policy diagnostics before discovery readiness.
#[allow(
    clippy::too_many_lines,
    reason = "ordered checked bootstrap and explicit partial-startup thread drain form one ownership boundary"
)]
pub fn serve_commands(
    checkpoint: &Path,
    discovery_run: &Path,
    config: ServeConfig,
    registry: Arc<crate::Registry>,
    options: crate::prepare::RunOptions,
    command_run: Option<&Path>,
    history_commands: Option<usize>,
) -> Result<(CheckpointServer, Vec<Diagnostic>), ServeError> {
    super::server::wire::validate_command_limits(&config.limits, config.server.cancel_requests)?;
    if config.accounting_work == 0 {
        return Err(
            discovery::error(ErrorKind::InvalidParams, "accounting_work must be positive").into(),
        );
    }
    let (store, work, mode) = if let Some(path) = command_run {
        let run = crate::rundir::RunDir::create(path)?;
        (
            crate::store::CheckpointStore::new(
                &run,
                None,
                &options.build,
                &options.workers,
                options.hermetic,
            ),
            Some(run.work()),
            sc_view::response::SessionMode::Live,
        )
    } else {
        (
            crate::store::CheckpointStore::temp(&options.build, &options.workers)?,
            None,
            sc_view::response::SessionMode::CheckpointReadOnly,
        )
    };
    let (session, mut notes) = crate::session::Session::from_service_checkpoint(
        Arc::clone(&registry),
        &options,
        checkpoint,
        store,
        work,
    )?;
    let metadata =
        super::metadata::FrozenMetadataPolicy::from_limits(&config.limits, config.accounting_work)?;
    let (catalog, publisher) = ViewCatalog::new_with_metadata(
        &config.limits,
        config.publication,
        Arc::new(SystemClock::default()),
        metadata,
        config.timing.as_ref(),
    )?;
    let mut session = session.with_views(publisher)?;
    let history = crate::session::SessionHistoryPolicy::new(
        history_commands.unwrap_or(crate::session::DEFAULT_MAX_ACCEPTED_COMMANDS),
        usize::try_from(config.limits.json_bytes).map_err(|_| {
            discovery::error(
                ErrorKind::InvalidParams,
                "history record byte cap exceeds platform",
            )
        })?,
    )?;
    session.enable_interactive(history)?;
    notes.push(history.startup_note());
    let identity = session
        .view_session()
        .ok_or_else(|| discovery::error(ErrorKind::Unavailable, "Session identity unavailable"))?;
    if session.canonical_command_key().is_none() {
        return Err(discovery::error(
            ErrorKind::Unavailable,
            "Session command authority unavailable",
        )
        .into());
    }
    catalog.synchronize();
    let catalog = Arc::new(catalog);
    let writer = crate::command_session::CommandSession::start(
        session,
        registry,
        options,
        mode,
        &config.limits,
        config.server.cancel_requests,
        &catalog.budget(),
    )?;
    let server = match ReadOnlyServer::with_commands(
        catalog,
        identity,
        config.limits,
        config.server,
        config.timing.as_ref(),
        Some(writer.handle()),
    ) {
        Ok(server) => Arc::new(server),
        Err(error) => {
            writer.join()?;
            return Err(error.into());
        }
    };
    let (mut publication, listener) = match Publication::bind(discovery_run) {
        Ok(publication) => publication,
        Err(error) => {
            server.join()?;
            writer.join()?;
            return Err(error.into());
        }
    };
    if let Err(error) = publication.publish(identity) {
        server.join()?;
        writer.join()?;
        return Err(error.into());
    }
    let closed = Arc::new(AtomicBool::new(false));
    let stop = Arc::clone(&closed);
    let accepting = Arc::clone(&server);
    let accept = thread::Builder::new()
        .name("view-accept".into())
        .spawn(move || {
            while !stop.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = accepting.attach(stream);
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::park_timeout(config.server.poll_interval);
                    }
                    Err(_) => break,
                }
            }
        })
        .map_err(discovery::io_error);
    let accept = match accept {
        Ok(accept) => accept,
        Err(error) => {
            server.join()?;
            writer.join()?;
            return Err(error.into());
        }
    };
    Ok((
        CheckpointServer {
            session: identity,
            closed,
            server,
            accept: Some(accept),
            publication: Some(publication),
            _publisher: None,
            writer: Some(writer),
        },
        notes,
    ))
}

pub(crate) fn read_frame(stream: &mut impl Read) -> Result<Frame, ViewError> {
    let limits = Limits::default();
    let mut header = [0; HEADER_BYTES];
    stream
        .read_exact(&mut header)
        .map_err(discovery::io_error)?;
    let header = FrameHeader::decode(&header, &limits)?;
    let mut payload = Vec::new();
    let mut chunk = [0; 8192];
    while payload.len() < header.payload_bytes {
        let remaining = header.payload_bytes - payload.len();
        let count = stream
            .read(&mut chunk[..remaining.min(8192)])
            .map_err(discovery::io_error)?;
        if count == 0 {
            return Err(discovery::io_error("truncated relay frame at EOF"));
        }
        payload.try_reserve(count).map_err(|_| {
            discovery::error(ErrorKind::ResourceExhausted, "cannot allocate relay frame")
        })?;
        payload.extend_from_slice(&chunk[..count]);
    }
    Ok(Frame {
        kind: header.kind,
        request_id: header.request_id,
        payload,
    })
}

/// Relay the client's hello unchanged on the actual connection, validate its
/// response against discovery, then relay bytes. No probe consumes a client request ID.
/// Framed error replies before hello remain recoverable and retain their exact IDs.
/// Input must read its descriptor without an additional userspace buffer.
/// # Errors
/// Returns discovery/session mismatch, malformed hello, or relay I/O failures.
pub fn rpc_proxy<I: Read + AsFd, O: Write>(
    run: &Path,
    mut input: I,
    mut output: O,
) -> Result<(), ViewError> {
    let (record, mut socket) = discovery::read(run)?;
    loop {
        let first = read_frame(&mut HandshakeInput {
            input: &mut input,
            socket: &socket,
        })?;
        let header = FrameHeader {
            kind: first.kind,
            request_id: first.request_id,
            payload_bytes: first.payload.len(),
        }
        .encode(&Limits::default())?;
        socket
            .write_all(&header)
            .and_then(|()| socket.write_all(&first.payload))
            .map_err(discovery::io_error)?;
        let reply = read_frame(&mut socket)?;
        // Error replies can precede a successful hello. Forward them without
        // changing the null or request ID; the server owns envelope validation.
        let failed = serde_json::from_slice::<serde_json::Value>(&reply.payload)
            .is_ok_and(|body| body.get("error").is_some() && body.get("id").is_some());
        if !failed {
            discovery::verify_hello(&reply, record.session, first.request_id)?;
        }
        output
            .write_all(&encode_frame(&reply, &Limits::default())?)
            .and_then(|()| output.flush())
            .map_err(discovery::io_error)?;
        if !failed {
            break;
        }
    }
    socket.set_read_timeout(None).map_err(discovery::io_error)?;
    socket
        .set_write_timeout(None)
        .map_err(discovery::io_error)?;
    sc_view::transport::relay(input, output, socket)
}

/// Poll before every partial handshake read, so server EOF interrupts a client
/// that has not supplied a complete first frame. No background reader is retained.
struct HandshakeInput<'a, I> {
    input: &'a mut I,
    socket: &'a std::os::unix::net::UnixStream,
}
impl<I: Read + AsFd> Read for HandshakeInput<'_, I> {
    fn read(&mut self, bytes: &mut [u8]) -> std::io::Result<usize> {
        use rustix::event::{PollFd, PollFlags, poll};
        loop {
            let (client, server) = {
                let mut fds = [
                    PollFd::new(self.input, PollFlags::IN),
                    PollFd::new(self.socket, PollFlags::IN),
                ];
                match poll(&mut fds, None) {
                    Ok(_) => (),
                    Err(error) if error == rustix::io::Errno::INTR => continue,
                    Err(error) => return Err(error.into()),
                }
                (fds[0].revents(), fds[1].revents())
            };
            if server.intersects(PollFlags::IN | PollFlags::HUP | PollFlags::ERR) {
                return Err(std::io::Error::other(
                    "server closed during client handshake",
                ));
            }
            if client.intersects(PollFlags::IN | PollFlags::HUP | PollFlags::ERR) {
                match self.input.read(bytes) {
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => (),
                    outcome => return outcome,
                }
            }
        }
    }
}
