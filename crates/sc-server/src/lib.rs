//! `siliconcraft serve`: tiles and inspection of one checkpoint over HTTP on a Unix socket.
//!
//! See `AGENTS.md` and the design page `view-server`.

mod api;
pub mod discovery;
mod hub;
mod job;
mod live;
mod on_demand;
pub mod pyramid;
mod query;
#[cfg(feature = "testing")]
pub mod testing;

#[cfg(feature = "testing")]
pub use job::gate;
pub use live::{Hooks, LiveOptions};
pub use on_demand::Limits as OnDemandLimits;

use std::convert::Infallible;
use std::io;
use std::os::unix::net::UnixListener as StdListener;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use craft_api::diag::Diagnostic;
use craft_db::Snapshot;
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper::{Request, Response};
use hyper_util::rt::{TokioIo, TokioTimer};
use sc_app::codes::{SERVE_ACCEPT_RETRY, SERVE_IO, SERVE_START, SERVE_STOPPED};
use sc_cmd_view::inspect::Limits;
use sc_tiles::Archive;
use tokio::sync::{Notify, Semaphore};

/// Every limit of the server, resolved once.
#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    /// Page and text limits of the inspection queries.
    pub limits: Limits,
    /// The page size when a request gives none.
    pub default_page: usize,
    /// Connections served at once; more wait in the listen queue.
    pub max_connections: usize,
    /// Threads that run inspection queries (the blocking pool).
    pub blocking_threads: usize,
    /// Threads that move bytes.
    pub io_threads: usize,
    /// The time a client has to send the headers of a request (also between requests).
    pub header_timeout: Duration,
    /// The longest request target (path and query) in bytes.
    pub max_uri: usize,
    /// The largest body of a `POST` in bytes.
    pub max_body: usize,
    /// How long `GET /v1/status?after_epoch=` waits for a new view.
    pub status_wait: Duration,
    /// How long the previous view is served after nobody asked for it.
    pub previous_ttl: Duration,
    /// The most changed tiles a status lists; more means "all".
    pub max_changed_tiles: usize,
    /// The most paths one `timing.paths` request may scan for a `from` name.
    pub max_scan: usize,
    /// The most rows one `design.find` may visit.
    pub max_work: u64,
    /// The largest body of a command reply in bytes; a bigger one is a 413.
    pub max_timing_bytes: usize,
    /// The limits of the tiles that are built on request.
    pub on_demand: OnDemandLimits,
    /// The knob values of `siliconcraft serve --set`, checked by the caller: on top of the defaults of a
    /// view, for its timer and its commands.
    pub knobs: craft_api::knob::KnobValues,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            limits: Limits::default(),
            default_page: 100,
            max_connections: 256,
            blocking_threads: 8,
            io_threads: 4,
            header_timeout: Duration::from_secs(30),
            max_uri: 8192,
            max_body: 1 << 20,
            status_wait: Duration::from_secs(25),
            previous_ttl: Duration::from_secs(60),
            max_changed_tiles: 4096,
            max_scan: 2000,
            max_work: 200_000_000,
            max_timing_bytes: 4 << 20,
            on_demand: OnDemandLimits::default(),
            knobs: craft_api::knob::KnobValues::new(),
        }
    }
}

/// What the server serves: the published views and, with `--live`, the session behind them.
pub struct State {
    pub(crate) hub: Arc<hub::Hub>,
    pub(crate) live: Option<Arc<live::Live>>,
    /// Names this server process: random at start, in the status and in every key, so a client
    /// can tell a restarted server from the one it knew (epochs and keys start again).
    pub(crate) instance: String,
    /// The commands the command route runs: the standard set, built by the first request. The
    /// route runs servable queries only, which depend on no option of a session.
    registry: std::sync::OnceLock<Option<Arc<sc_app::Registry>>>,
}

/// 16 hex digits that differ between processes and between servers of one process.
fn new_instance() -> String {
    use std::hash::{BuildHasher, Hasher};
    static SERVERS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u32(std::process::id());
    h.write_u64(SERVERS.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
    format!("{:016x}", h.finish())
}

impl State {
    /// A state that serves `snapshot` and `archive` and runs no commands.
    #[must_use]
    pub fn new(snapshot: Arc<Snapshot>, archive: Arc<Archive>, config: Config) -> Self {
        Self::over(snapshot, hub::Tiles::Pyramid(archive), config)
    }

    fn over(snapshot: Arc<Snapshot>, tiles: hub::Tiles, config: Config) -> Self {
        let first = hub::View::new(snapshot, tiles, 0, None, None, &config.knobs);
        Self {
            hub: Arc::new(hub::Hub::new(first, config)),
            live: None,
            instance: new_instance(),
            registry: std::sync::OnceLock::new(),
        }
    }

    /// The commands of the command route.
    pub(crate) fn registry(&self) -> Option<Arc<sc_app::Registry>> {
        self.registry
            .get_or_init(|| {
                let build =
                    craft_cmd_base::BuildId::from_parts(env!("CARGO_PKG_VERSION"), None, false);
                sc_app::Registry::standard(&build).ok().map(Arc::new)
            })
            .clone()
    }

    /// The content id (hex) of the current view.
    #[must_use]
    pub fn content_id(&self) -> String {
        self.hub.current().cid.clone()
    }
}

/// Asks a running [`serve`] to return.
#[derive(Default)]
pub struct Stop(Notify);

impl Stop {
    /// Makes `serve` return after it stops accepting.
    pub fn stop(&self) {
        self.0.notify_one();
    }
}

/// Where the server sends its notes while it runs.
pub type NoteFn = Arc<dyn Fn(Diagnostic) + Send + Sync>;

/// How long the accept loop waits after an error that can pass.
const ACCEPT_BACKOFF: Duration = Duration::from_millis(50);

/// Errors of `accept` that can pass: no file descriptors or memory for the moment, a connection
/// that was aborted before it was accepted, a signal.
fn transient(e: &io::Error) -> bool {
    use rustix::io::Errno;
    matches!(
        e.kind(),
        io::ErrorKind::ConnectionAborted
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::Interrupted
            | io::ErrorKind::WouldBlock
            | io::ErrorKind::TimedOut
            | io::ErrorKind::OutOfMemory
    ) || e
        .raw_os_error()
        .map(Errno::from_raw_os_error)
        .is_some_and(|n| {
            matches!(
                n,
                Errno::MFILE | Errno::NFILE | Errno::NOBUFS | Errno::NOMEM
            )
        })
}

/// Accepts one connection. An error that can pass is noted once (for the whole run of them) and
/// retried after `backoff`; any other error is returned.
async fn accept_retry<S>(
    mut accept: impl AsyncFnMut() -> io::Result<S>,
    backoff: Duration,
    note: &(dyn Fn(Diagnostic) + Sync),
) -> io::Result<S> {
    let mut noted = false;
    loop {
        match accept().await {
            Ok(stream) => return Ok(stream),
            Err(e) if transient(&e) => {
                if !noted {
                    note(Diagnostic::new(
                        SERVE_ACCEPT_RETRY,
                        format!("accepting a connection failed, trying again: {e}"),
                    ));
                    noted = true;
                }
                tokio::time::sleep(backoff).await;
            }
            Err(e) => return Err(e),
        }
    }
}

/// Serves `state` on `listener` until `stop` is called. Blocks.
///
/// Each connection is its own task; a client that reads nothing stalls only its own task.
/// Queries run on a bounded blocking pool.
///
/// An accept error that can pass (too many open files, an aborted connection) is passed to `note`
/// and the loop goes on after a short wait.
///
/// # Errors
/// The I/O error that stops the runtime or the accept loop.
pub fn serve(
    state: Arc<State>,
    listener: StdListener,
    stop: &Stop,
    note: &(dyn Fn(Diagnostic) + Sync),
) -> io::Result<()> {
    listener.set_nonblocking(true)?;
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(state.hub.config.io_threads.max(1))
        .max_blocking_threads(state.hub.config.blocking_threads.max(1))
        .enable_io()
        .enable_time()
        .build()?;
    let permits = Arc::new(Semaphore::new(state.hub.config.max_connections.max(1)));
    rt.block_on(async move {
        let listener = tokio::net::UnixListener::from_std(listener)?;
        loop {
            let permit = tokio::select! {
                () = stop.0.notified() => return Ok(()),
                p = Arc::clone(&permits).acquire_owned() => match p {
                    Ok(p) => p,
                    Err(_) => return Ok(()),
                },
            };
            let stream = tokio::select! {
                () = stop.0.notified() => return Ok(()),
                accepted = accept_retry(async || listener.accept().await.map(|a| a.0), ACCEPT_BACKOFF, note) => accepted?,
            };
            let state = Arc::clone(&state);
            tokio::spawn(async move {
                let timeout = state.hub.config.header_timeout;
                let service = service_fn(move |req: Request<Incoming>| {
                    let state = Arc::clone(&state);
                    async move { Ok::<Response<_>, Infallible>(api::route(state, req).await) }
                });
                // A client that hangs up is not an error of the server.
                let _ = hyper::server::conn::http1::Builder::new()
                    .timer(TokioTimer::new())
                    .header_read_timeout(timeout)
                    .keep_alive(true)
                    .serve_connection(TokioIo::new(stream), service)
                    .await;
                drop(permit);
            });
        }
    })
}

/// What `siliconcraft serve` needs.
pub struct Options {
    /// The checkpoint to serve.
    pub checkpoint: PathBuf,
    /// The run directory (sockets, record, sidecars).
    pub run: PathBuf,
    /// The tool version the checkpoint must have been written by (`sc_app::store::tool_version`).
    pub tool_version: String,
    /// Reject a checkpoint of another tool version instead of noting it.
    pub hermetic: bool,
    /// Threads of the pyramid build; 0 for all cores.
    pub build_threads: usize,
    /// Build each tile when it is asked for, and no pyramid. Not with `live`.
    pub on_demand: bool,
    /// The limits.
    pub config: Config,
    /// Run commands on a session (`--live`); without it the server only reads.
    pub live: Option<LiveOptions>,
}

/// A server that is ready to accept: the checkpoint is loaded, the pyramid exists (or the survey
/// for tiles on request) and the socket and the record are published.
pub struct Ready {
    /// What is served.
    pub state: Arc<State>,
    /// The notes of loading and of the pyramid build.
    pub notes: Vec<Diagnostic>,
    /// The pyramid file; `None` when the tiles are built on request.
    pub pyramid: Option<PathBuf>,
    /// True when the pyramid of this checkpoint and builder version was reused.
    pub reused: bool,
    listener: StdListener,
    _publication: discovery::Publication,
}

impl Ready {
    /// Serves until `stop` is called; then the socket and the record are removed and the session
    /// threads end.
    ///
    /// # Errors
    /// `APP1407` when the server stops on an I/O error.
    pub fn serve(self, stop: &Stop, note: &NoteFn) -> Result<(), Diagnostic> {
        if let Some(live) = &self.state.live {
            live.set_note(Arc::clone(note));
        }
        let result = serve(Arc::clone(&self.state), self.listener, stop, &**note)
            .map_err(|e| Diagnostic::new(SERVE_STOPPED, format!("the server stopped: {e}")));
        if let Some(live) = &self.state.live {
            live.shutdown();
        }
        result
    }
}

/// The checkpoint, loaded for reading or as the input of a live session.
struct Loaded {
    snapshot: Arc<Snapshot>,
    hash: craft_db::checkpoint::CheckpointHash,
    notes: Vec<Diagnostic>,
    session: Option<(
        sc_app::session::Session,
        sc_app::session::CancelHandle,
        Arc<live::Ring>,
    )>,
}

fn load(opts: &Options) -> Result<Loaded, Diagnostic> {
    let Some(live) = &opts.live else {
        let (loaded, hash) =
            sc_app::store::load_service_input(&opts.checkpoint, &opts.tool_version, opts.hermetic)?;
        return Ok(Loaded {
            snapshot: loaded.db.capture_view(),
            hash,
            notes: loaded.notes,
            session: None,
        });
    };
    let run = sc_app::rundir::RunDir::create(&live.work)?;
    let store = sc_app::store::CheckpointStore::new(
        &run,
        None,
        &live.options.build,
        &live.options.workers,
        live.options.hermetic,
    );
    let (session, notes) = sc_app::session::Session::from_service_checkpoint(
        Arc::clone(&live.registry),
        &live.options,
        &opts.checkpoint,
        store,
        Some(run.work()),
    )?;
    let cancel = sc_app::session::CancelHandle::default();
    let ring = Arc::new(live::Ring::new(live.observations));
    let session = session
        .with_cancel(cancel.clone())
        .with_live(Arc::clone(&ring) as Arc<dyn sc_app::stream::StreamListener>);
    let hash = session.accepted_hash().ok_or_else(|| {
        Diagnostic::new(
            SERVE_IO,
            "the session has no accepted input to name its pyramid by",
        )
    })?;
    Ok(Loaded {
        snapshot: session.db().capture_view(),
        hash,
        notes,
        session: Some((session, cancel, ring)),
    })
}

/// The tiles of `snapshot` that are built on request: the survey of the design is made here.
fn tiles_on_demand(
    opts: &Options,
    snapshot: &Arc<Snapshot>,
    source: &[u8],
) -> Result<on_demand::OnDemand, Diagnostic> {
    let pool = craft_kernel::pool::pool(opts.build_threads)?;
    let survey = pool.install(|| {
        sc_tiles::Survey::of(&snapshot.design, source, &sc_tiles::BuildOptions::default())
    });
    Ok(on_demand::OnDemand::new(
        Arc::clone(snapshot),
        survey,
        pool,
        opts.config.on_demand,
        Some(opts.run.clone()),
    ))
}

/// Takes the run directory, loads the checkpoint, builds or reuses the pyramid and publishes the
/// socket and `session.json`. With `live` it also starts the session and the pyramid builder. With
/// `on_demand` there is no pyramid.
///
/// # Errors
/// `APP1410` when `live` and `on_demand` are both set. A diagnostic of the run directory
/// (`APP1401`, `APP1402`, `APP1403`), of the checkpoint reader and the store, or of the pyramid
/// (`APP1405`, `TIL` codes).
pub fn prepare(opts: &Options) -> Result<Ready, Diagnostic> {
    if opts.on_demand && opts.live.is_some() {
        return Err(Diagnostic::new(
            SERVE_START,
            "a live session needs the whole pyramid: it cannot build the tiles on request",
        ));
    }
    let mut publication = discovery::Publication::lock(&opts.run)?;
    let loaded = load(opts)?;
    let mut notes = loaded.notes;
    let (tiles, pyramid_path, reused) = if opts.on_demand {
        let tiles = tiles_on_demand(opts, &loaded.snapshot, &loaded.hash.0.0)?;
        notes.extend(
            tiles
                .meta()
                .notes
                .iter()
                .filter_map(sc_tiles::Note::diagnostic),
        );
        (hub::Tiles::OnDemand(Arc::new(tiles)), None, false)
    } else {
        let pyramid = pyramid::ensure(
            publication.dir().path(),
            &loaded.hash.0.0,
            &loaded.snapshot.design,
            opts.build_threads,
        )?;
        notes.extend(pyramid.notes);
        let tiles = hub::Tiles::Pyramid(Arc::new(pyramid.archive));
        (tiles, Some(pyramid.path), pyramid.reused)
    };
    let mut state = State::over(loaded.snapshot, tiles, opts.config.clone());
    if let (Some((session, cancel, ring)), Some(live_opts)) = (loaded.session, &opts.live) {
        let _ = state.registry.set(Some(Arc::clone(&live_opts.registry)));
        let live = live::Live::start(
            session,
            cancel,
            ring,
            live_opts,
            Arc::clone(&state.hub),
            publication.dir().path().join("tiles"),
            opts.build_threads,
            state.instance.clone(),
        )?;
        state.live = Some(Arc::new(live));
    }
    let state = Arc::new(state);
    let published = publication
        .bind()
        .and_then(|listener| publication.publish(&state.content_id()).map(|()| listener));
    let listener = match published {
        Ok(listener) => listener,
        Err(d) => {
            // The session threads must not outlive a server that never started.
            if let Some(live) = &state.live {
                live.shutdown();
            }
            return Err(d);
        }
    };
    Ok(Ready {
        state,
        notes,
        pyramid: pyramid_path,
        reused,
        listener,
        _publication: publication,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn os(errno: rustix::io::Errno) -> io::Error {
        io::Error::from_raw_os_error(errno.raw_os_error())
    }

    #[test]
    fn transient_errors_are_the_ones_that_can_pass() {
        use rustix::io::Errno;
        for e in [Errno::MFILE, Errno::NFILE, Errno::NOBUFS, Errno::NOMEM] {
            assert!(transient(&os(e)), "{e:?}");
        }
        assert!(transient(&io::Error::from(
            io::ErrorKind::ConnectionAborted
        )));
        assert!(!transient(&os(Errno::BADF)));
        assert!(!transient(&os(Errno::INVAL)));
        assert!(!transient(&io::Error::from(
            io::ErrorKind::PermissionDenied
        )));
    }

    #[tokio::test(start_paused = true)]
    async fn accept_goes_on_after_transient_errors_and_notes_them_once() {
        use rustix::io::Errno;
        let calls = AtomicUsize::new(0);
        let notes = Mutex::new(Vec::new());
        let note = |d: Diagnostic| notes.lock().unwrap().push(d);
        let got = accept_retry(
            async || match calls.fetch_add(1, Ordering::SeqCst) {
                0..=2 => Err(os(Errno::MFILE)),
                _ => Ok(7u8),
            },
            Duration::from_millis(50),
            &note,
        )
        .await
        .unwrap();
        assert_eq!(got, 7);
        assert_eq!(calls.load(Ordering::SeqCst), 4);
        let notes = notes.lock().unwrap();
        assert_eq!(notes.len(), 1, "one note for a run of errors");
        assert_eq!(notes[0].code().as_str(), SERVE_ACCEPT_RETRY.as_str());
        assert!(
            notes[0].message.contains("trying again"),
            "{}",
            notes[0].message
        );
    }

    #[tokio::test(start_paused = true)]
    async fn accept_ends_on_a_permanent_error() {
        use rustix::io::Errno;
        let calls = AtomicUsize::new(0);
        let note = |_: Diagnostic| panic!("no note for a permanent error");
        let e = accept_retry::<u8>(
            async || {
                calls.fetch_add(1, Ordering::SeqCst);
                Err(os(Errno::BADF))
            },
            Duration::from_millis(50),
            &note,
        )
        .await
        .unwrap_err();
        assert_eq!(e.raw_os_error(), Some(Errno::BADF.raw_os_error()));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }
}
