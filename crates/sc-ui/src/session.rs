//! One open design: the server (started by this process, reached through an ssh forward, or
//! somebody else's) and the threads that talk to it.
//!
//! Everything that waits for the network runs on a thread of this module. The UI thread only
//! reads the shared state, sends requests and takes replies, so a slow or dead server never
//! stops the window.
//!
//! The processes this module starts are owned by the [`Session`]: they are stopped when it is
//! dropped and when opening fails.

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use sc_tiles::route::ClientMeta;
use serde_json::Value;

use crate::client::{Api, Entry, Fail, History, Props, Status};
use crate::webfiles::Recorder;
use crate::webnet::Store;

/// The newest observations the UI keeps.
const OBSERVATION_LINES: usize = 2000;
/// How long a start of a server may take (a large checkpoint loads for minutes).
const START_TIMEOUT: Duration = Duration::from_mins(30);

/// The state of the connection to the server.
#[derive(Clone, Debug, PartialEq)]
pub enum Link {
    /// The last call worked.
    Up,
    /// The last call failed; the session keeps trying.
    Down(String),
}

/// What the threads of a session have learned.
#[derive(Clone, Debug)]
pub struct Shared {
    /// The connection.
    pub link: Link,
    /// The last status.
    pub status: Option<Status>,
    /// The pyramid of `status.content_id`.
    pub meta: Option<ClientMeta>,
    /// The history of the session.
    pub history: History,
    /// The newest live events as text lines, with their numbers.
    pub observations: Vec<(u64, String)>,
    /// Counts every change, so the UI can see that something happened.
    pub version: u64,
}

type Lock<'a> = MutexGuard<'a, Shared>;

fn lock(m: &Mutex<Shared>) -> Lock<'_> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A request to the server, answered on a worker thread.
#[derive(Clone, Debug)]
pub enum Req {
    /// The properties of an object.
    Properties {
        /// The content id the row belongs to.
        cid: String,
        /// The kind.
        kind: String,
        /// The row.
        id: u32,
    },
    /// A name search.
    Search {
        /// The content id.
        cid: String,
        /// The text.
        q: String,
        /// Look for the net of exactly this name, not for what the text fuzzy-matches.
        exact: bool,
    },
    /// The endpoints of a net.
    Net {
        /// The content id.
        cid: String,
        /// The net row.
        id: u32,
    },
    /// The pins of a net with their places.
    NetPoints {
        /// The content id.
        cid: String,
        /// The net row.
        id: u32,
    },
    /// The wires and vias of a net, bounded to `window` when given.
    NetShapes {
        /// The content id.
        cid: String,
        /// The net row.
        id: u32,
        /// `[x0, y0, x1, y1]` in DBU.
        window: Option<[i32; 4]>,
    },
    /// The pins of an instance and the other ends of their nets.
    Connections {
        /// The content id.
        cid: String,
        /// The instance row.
        id: u32,
    },
    /// A registry command, issued against the state of the last status.
    Command {
        /// The command id.
        command: String,
        /// The parameters.
        params: Value,
    },
    /// Undo (false) or redo (true) the nearest accepted mutation.
    Action {
        /// Redo instead of undo.
        redo: bool,
    },
    /// Cancel the running command.
    Cancel,
    /// A request of the timing views.
    Timing(crate::timing::Ask),
    /// A request of the clock tree panel.
    Ctree(crate::ctree::Ask),
    /// A request of the DRC panel.
    Drc(crate::drc::Ask),
    /// A request of the hierarchy browser.
    Hier(crate::hier::Ask),
    /// A request of the route map.
    Route(crate::routemap::Ask),
}

/// The answer to a [`Req`].
#[allow(
    clippy::large_enum_variant,
    reason = "one answer per request, taken at once"
)]
#[derive(Clone, Debug)]
pub enum Resp {
    /// Properties.
    Properties(Props),
    /// A search page.
    Search {
        /// The rows, best first.
        items: Vec<Entry>,
    },
    /// The boxes of the instances on a net, and the pin names.
    Net {
        /// The net row.
        id: u32,
        /// The endpoints.
        endpoints: Vec<crate::client::Endpoint>,
    },
    /// The pins of a net.
    NetPoints {
        /// The content id asked.
        cid: String,
        /// The net row.
        id: u32,
        /// The pins.
        pins: Vec<crate::client::PointRow>,
        /// True when the net has more pins than were read.
        cut: bool,
    },
    /// The wiring of a net.
    NetShapes {
        /// The content id asked.
        cid: String,
        /// The net row.
        id: u32,
        /// The window asked.
        window: Option<[i32; 4]>,
        /// The rectangles.
        items: Vec<crate::client::ShapeRow>,
        /// True when the server had more.
        cut: bool,
    },
    /// The connections of an instance.
    Connections {
        /// The content id asked.
        cid: String,
        /// The instance row.
        id: u32,
        /// One row per pin.
        rows: Vec<crate::client::ConnRow>,
        /// True when the instance has more pins than the request reads.
        cut: bool,
    },
    /// The report of a command, undo or redo.
    Report(Value),
    /// A cancel was requested.
    Cancelled,
    /// The answer to a timing request.
    Timing(crate::timing::Answer),
    /// The answer to a clock tree request.
    Ctree(crate::ctree::Answer),
    /// The answer to a DRC request.
    Drc(crate::drc::Answer),
    /// The answer to a route map request.
    Route(crate::routemap::Answer),
    /// The answer to a hierarchy request.
    Hier(crate::hier::Answer),
    /// The request failed.
    Failed(String),
}

/// The processes and folders a session owns.
#[derive(Default)]
pub struct Owned {
    children: Vec<Child>,
    /// The standard input of the servers this session started, by process id. A server started
    /// with `--exit-on-stdin-close` stops when it is closed, which is how a process on another
    /// machine learns that its client is gone.
    stdins: Vec<(u32, std::process::ChildStdin)>,
    dirs: Vec<tempfile::TempDir>,
}

/// The supervisor of a process that must not outlive the viewer. It starts the program in the
/// background and keeps its process id, and a reader (the shell itself: `read` is a builtin, so
/// there is no process to leave behind) waits on the standard input. The input is a pipe whose
/// other end only the viewer holds, so when the viewer ends in any way (a drop, a panic, SIGTERM,
/// SIGKILL, a crash) the kernel closes the pipe, the read returns and the program is killed by
/// the id the supervisor saved: not by name, not by parent id, so nothing else is touched and
/// nothing depends on `pkill`. The program is started first and the reader after, so a viewer
/// that dies at once still finds the program to kill. (A background job of a shell reads
/// `/dev/null`, so the pipe is kept on descriptor 3 for the reader, and the program does not
/// hold it.) No `unsafe` is needed (a parent death signal or a process group would be), and it
/// works the same on Linux and macOS, where there is no parent death signal. When the program
/// ends by itself the reader is stopped and the supervisor ends with the status of the program,
/// which is how the viewer sees that a forward died.
const SUPERVISOR: &str = r#"exec 3<&0
"$@" </dev/null 3<&- &
p=$!
( while read -r _line <&3; do :; done; kill "$p" 2>/dev/null ) &
k=$!
wait "$p"
s=$?
kill "$k" 2>/dev/null
exit "$s""#;

/// Starts `program args` under the [`SUPERVISOR`]; returns the supervisor and the input the viewer
/// keeps open for as long as the program is to live.
fn spawn_supervised(
    program: &str,
    args: &[String],
) -> std::io::Result<(Child, std::process::ChildStdin)> {
    let mut child = Command::new("sh")
        .arg("-c")
        .arg(SUPERVISOR)
        .arg("sh")
        .arg(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let input = child
        .stdin
        .take()
        .ok_or_else(|| std::io::Error::other("no input pipe"))?;
    Ok((child, input))
}

/// Waits up to `total` for `child` to end.
fn wait_for_exit(child: &mut Child, total: Duration) {
    let tick = Duration::from_millis(25);
    let mut waited = Duration::ZERO;
    while waited < total {
        if child.try_wait().ok().flatten().is_some() {
            return;
        }
        std::thread::sleep(tick);
        waited += tick;
    }
}

/// Stops a process: SIGTERM, a short wait, then SIGKILL.
fn terminate(child: &mut Child) {
    if child.try_wait().ok().flatten().is_some() {
        return;
    }
    let _ = Command::new("kill")
        .arg("-TERM")
        .arg(child.id().to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    for _ in 0..40 {
        if child.try_wait().ok().flatten().is_some() {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = child.kill();
    let _ = child.wait();
}

impl Owned {
    fn adopt(&mut self, child: Child) {
        self.children.push(child);
    }

    /// The process ids of the owned processes.
    #[cfg(test)]
    fn pids(&self) -> Vec<u32> {
        self.children.iter().map(Child::id).collect()
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        for child in self.children.iter_mut().rev() {
            // A server with an input of ours is told first and given a moment to end by itself,
            // so that `ssh` can pass the end of the input on before it is signalled.
            if let Some(at) = self.stdins.iter().position(|(pid, _)| *pid == child.id()) {
                drop(self.stdins.swap_remove(at));
                wait_for_exit(child, Duration::from_secs(2));
            }
            terminate(child);
        }
    }
}

type Repaint = Arc<dyn Fn() + Send + Sync>;

/// An open design.
pub struct Session {
    api: Api,
    shared: Arc<Mutex<Shared>>,
    engine: Engine,
    stop: Arc<AtomicBool>,
    next_ticket: Mutex<u64>,
    #[allow(
        dead_code,
        reason = "owns the processes; dropping the session stops them"
    )]
    owned: Owned,
    label: String,
}

/// What runs the requests of a session: worker threads, or the frames of the window (a snapshot
/// in the browser, which has no threads).
enum Engine {
    Threads {
        jobs: Sender<(u64, Req)>,
        replies: Mutex<Receiver<(u64, Resp)>>,
    },
    Inline(Inline),
}

/// The queue of the requests of a snapshot. A request whose files have not all arrived stays
/// queued and runs again when a file has arrived; it never answers before it is complete.
#[derive(Default)]
struct Inline {
    queue: Mutex<VecDeque<(u64, Req)>>,
    /// The generation of the store at the last run that left requests waiting; nothing is run
    /// again until it moves or a new request comes.
    parked: Mutex<Option<u64>>,
}

/// The requests a frame of a snapshot runs at most.
const INLINE_JOBS_PER_FRAME: usize = 4;

impl Inline {
    fn push(&self, ticket: u64, req: Req) {
        self.queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push_back((ticket, req));
        *self
            .parked
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }

    fn run(&self, api: &Api, shared: &Mutex<Shared>) -> Vec<(u64, Resp)> {
        let Some(store) = api.store() else {
            return Vec::new();
        };
        let generation = store.generation();
        let mut parked = self
            .parked
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if *parked == Some(generation) {
            return Vec::new();
        }
        let mut queue = self
            .queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut done = Vec::new();
        let mut waiting = VecDeque::new();
        for _ in 0..queue.len().min(INLINE_JOBS_PER_FRAME) {
            let Some((ticket, req)) = queue.pop_front() else {
                break;
            };
            let _ = store.take_pending_seen();
            let resp = serve_job(api, shared, req.clone());
            let pending = store.take_pending_seen();
            store.end_job(!pending);
            if pending {
                waiting.push_back((ticket, req));
            } else {
                done.push((ticket, resp));
            }
        }
        // The ones that wait go behind the ones not tried yet.
        let untried = queue.len();
        queue.append(&mut waiting);
        *parked = (untried == 0 && !queue.is_empty()).then_some(generation);
        done
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // The threads end when their current call returns; the owned processes are stopped when
        // `owned` drops, after this.
        self.stop.store(true, Ordering::SeqCst);
    }
}

fn sleep_unless_stopped(stop: &AtomicBool, total: Duration) {
    let tick = Duration::from_millis(50);
    let mut waited = Duration::ZERO;
    while waited < total && !stop.load(Ordering::SeqCst) {
        std::thread::sleep(tick);
        waited += tick;
    }
}

fn apply_status(shared: &Mutex<Shared>, api: &Api, st: &Status, repaint: &Repaint) {
    let need_meta = {
        let mut s = lock(shared);
        // A restarted server counts its epochs from 0 again: its first status is the truth.
        let newer = s
            .status
            .as_ref()
            .is_none_or(|old| st.instance != old.instance || st.epoch >= old.epoch);
        let was_down = s.link != Link::Up;
        s.link = Link::Up;
        if newer {
            let need = s.meta.as_ref().is_none_or(|m| m.cid != st.content_id);
            s.status = Some(st.clone());
            s.version += 1;
            need.then(|| st.content_id.clone())
        } else {
            if was_down {
                s.version += 1;
            }
            None
        }
    };
    if let Some(cid) = need_meta {
        // The pyramid of the new content id; a server that moved on again meanwhile gives a
        // newer one, which the next status replaces.
        if let Ok(meta) = api.meta()
            && meta.cid == cid
        {
            let mut s = lock(shared);
            s.meta = Some(meta);
            s.version += 1;
        }
    }
    repaint();
}

fn mark_down(shared: &Mutex<Shared>, why: &str, repaint: &Repaint) {
    let mut s = lock(shared);
    let down = Link::Down(why.to_owned());
    if s.link != down {
        s.link = down;
        s.version += 1;
    }
    drop(s);
    repaint();
}

/// The long poll of the status: a new view is seen as soon as it is published.
fn watch(api: &Api, shared: &Mutex<Shared>, stop: &AtomicBool, repaint: &Repaint) {
    let mut after: Option<u64> = None;
    while !stop.load(Ordering::SeqCst) {
        match api.status(after) {
            Ok(st) => {
                after = Some(st.epoch);
                apply_status(shared, api, &st, repaint);
            }
            Err(Fail::Disconnected(e)) => {
                after = None;
                mark_down(shared, &e, repaint);
                sleep_unless_stopped(stop, Duration::from_millis(700));
            }
            Err(e) => {
                after = None;
                mark_down(shared, &e.to_string(), repaint);
                sleep_unless_stopped(stop, Duration::from_millis(1500));
            }
        }
    }
}

fn event_text(e: &Value) -> String {
    let s = |k: &str| e[k].as_str().unwrap_or("").to_owned();
    match e["kind"].as_str().unwrap_or("") {
        "step_begin" => format!("start {} ({})", s("step"), s("command")),
        "open" => {
            let span = &e["span"];
            let what = match (span["phase"]["name"].as_str(), span["unit"]["key"].as_str()) {
                (Some(name), _) => name.to_owned(),
                (None, Some(key)) => format!("unit {key}"),
                (None, None) => String::new(),
            };
            format!("begin {} {what}", s("step"))
        }
        "close" => format!("end {} #{}", s("step"), e["id"]),
        "count" => format!("{}: {} of {}", s("step"), e["done"], e["total"]),
        "row" => format!("{} {} {}", s("step"), s("row_kind"), e["iter"]),
        "stop" => format!("{} {} stopped: {}", s("step"), s("row_kind"), s("code")),
        "metric" => format!("{} {} = {}", s("step"), s("name"), e["value"]),
        "step_end" => format!("end {}", s("step")),
        other => other.to_owned(),
    }
}

/// The activity, the observations and the history, a few times a second.
fn pulse(api: &Api, shared: &Mutex<Shared>, stop: &AtomicBool, repaint: &Repaint) {
    let mut after = 0u64;
    let mut seen_state: Option<Value> = None;
    while !stop.load(Ordering::SeqCst) {
        sleep_unless_stopped(stop, Duration::from_millis(400));
        let Ok(st) = api.status(None) else { continue };
        let live = st.mode == "live";
        let state = st.command_state.clone();
        apply_status(shared, api, &st, repaint);
        if !live {
            continue;
        }
        if let Ok(page) = api.observations(after, 200) {
            if !page.items.is_empty() {
                let mut s = lock(shared);
                for o in page.items {
                    s.observations.push((o.seq, event_text(&o.event)));
                }
                let n = s.observations.len();
                if n > OBSERVATION_LINES {
                    s.observations.drain(..n - OBSERVATION_LINES);
                }
                s.version += 1;
                drop(s);
                repaint();
            }
            after = page.next;
        }
        if seen_state != state {
            if let Ok(h) = api.history() {
                let mut s = lock(shared);
                s.history = h;
                s.version += 1;
                drop(s);
                repaint();
            }
            seen_state = state;
        }
    }
}

#[allow(clippy::too_many_lines, reason = "one arm per kind of request")]
pub(crate) fn serve_job(api: &Api, shared: &Mutex<Shared>, req: Req) -> Resp {
    let fail = |e: Fail| Resp::Failed(e.to_string());
    match req {
        Req::Properties { cid, kind, id } => match api.properties(&cid, &kind, id) {
            Ok(p) => Resp::Properties(p),
            Err(e) => fail(e),
        },
        Req::Search { cid, q, exact } => match api.search(&cid, &q, exact, 100) {
            Ok(p) => Resp::Search { items: p.items },
            Err(e) => fail(e),
        },
        Req::Net { cid, id } => {
            let mut endpoints = Vec::new();
            let mut after = 0;
            // A net of thousands of pins is read in pages; a bound keeps one click cheap.
            for _ in 0..20 {
                match api.net(&cid, id, after, 1000) {
                    Ok(p) => {
                        endpoints.extend(p.items);
                        match p.next {
                            Some(n) => after = n,
                            None => break,
                        }
                    }
                    Err(e) => return fail(e),
                }
            }
            Resp::Net { id, endpoints }
        }
        Req::NetPoints { cid, id } => {
            let mut pins = Vec::new();
            let mut after = 0;
            let mut cut = false;
            for page in 0..crate::netview::POINT_PAGES {
                match api.net_points(&cid, id, after, 1000) {
                    Ok(p) => {
                        pins.extend(p.items);
                        match p.next {
                            Some(n) if page + 1 < crate::netview::POINT_PAGES => after = n,
                            Some(_) => cut = true,
                            None => break,
                        }
                    }
                    Err(e) => return fail(e),
                }
            }
            Resp::NetPoints { cid, id, pins, cut }
        }
        Req::NetShapes { cid, id, window } => {
            match api.net_shapes(&cid, id, window, crate::netview::SHAPE_LIMIT) {
                Ok(r) => Resp::NetShapes {
                    cid,
                    id,
                    window,
                    items: r.items,
                    cut: r.cut,
                },
                Err(e) => fail(e),
            }
        }
        Req::Connections { cid, id } => {
            match api.connections(
                &cid,
                id,
                0,
                crate::netview::CONN_PINS,
                crate::netview::NEAREST,
            ) {
                Ok(p) => Resp::Connections {
                    cid,
                    id,
                    cut: p.next.is_some(),
                    rows: p.items,
                },
                Err(e) => fail(e),
            }
        }
        Req::Command { command, params } => {
            let key = lock(shared).status.as_ref().and_then(|s| s.key.clone());
            let Some(key) = key else {
                return Resp::Failed(
                    "this server runs no commands (it was not started with --live)".into(),
                );
            };
            match api.command(&command, &params, &key) {
                Ok(v) => Resp::Report(v),
                Err(e) => fail(e),
            }
        }
        Req::Action { redo } => {
            let state = lock(shared)
                .status
                .as_ref()
                .and_then(|s| s.command_state.clone());
            let Some(state) = state else {
                return Resp::Failed("this server has no history to undo".into());
            };
            match api.action(redo, &state) {
                Ok(v) => Resp::Report(v),
                Err(e) => fail(e),
            }
        }
        Req::Timing(ask) => Resp::Timing(crate::timing::serve(api, ask)),
        Req::Ctree(ask) => Resp::Ctree(crate::ctree::wire::serve(api, ask)),
        Req::Drc(ask) => Resp::Drc(crate::drc::wire::serve(api, ask)),
        Req::Hier(ask) => Resp::Hier(crate::hier::wire::serve(api, ask)),
        Req::Route(ask) => Resp::Route(crate::routemap::serve(api, ask)),
        Req::Cancel => match api.cancel() {
            Ok(_) => Resp::Cancelled,
            Err(e) => fail(e),
        },
    }
}

/// What a start of the server printed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ready {
    /// The socket of the server, on the host that runs it.
    pub socket: PathBuf,
}

/// A reading of the clock for a time limit; it never reaches a result.
struct Clock(std::time::Instant);

impl Clock {
    #[allow(
        clippy::disallowed_methods,
        reason = "a time limit for starting a server"
    )]
    fn now() -> Self {
        Self(std::time::Instant::now())
    }

    fn elapsed(&self) -> Duration {
        self.0.elapsed()
    }
}

fn tail(lines: &Mutex<Vec<String>>) -> String {
    let l = lines
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    l.join("\n")
}

/// Starts `cmd` and waits for the first line of its output: the JSON of `siliconcraft serve` that names
/// the socket. A process that ends first is an error with what it wrote to its error stream.
fn start_server(
    cmd: &mut Command,
    owned: &mut Owned,
    cancel: &AtomicBool,
) -> Result<Ready, String> {
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("cannot start {}: {e}", cmd.get_program().to_string_lossy()))?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let errors = Arc::new(Mutex::new(Vec::<String>::new()));
    if let Some(err) = stderr {
        let errors = Arc::clone(&errors);
        let _ = std::thread::Builder::new()
            .name("serve-stderr".into())
            .spawn(move || {
                for line in BufReader::new(err).lines().map_while(Result::ok) {
                    let mut l = errors
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    l.push(line);
                    // Only the last lines matter.
                    if l.len() > 30 {
                        l.remove(0);
                    }
                }
            });
    }
    let (tx, rx) = channel::<String>();
    if let Some(out) = stdout {
        let _ = std::thread::Builder::new()
            .name("serve-stdout".into())
            .spawn(move || {
                let mut line = String::new();
                let mut r = BufReader::new(out);
                if r.read_line(&mut line).is_ok_and(|n| n > 0) {
                    let _ = tx.send(line);
                }
                // Keep the pipe open and drained so the server never blocks on it.
                let _ = std::io::copy(&mut r.take(u64::MAX), &mut std::io::sink());
            });
    }
    if let Some(stdin) = child.stdin.take() {
        owned.stdins.push((child.id(), stdin));
    }
    owned.adopt(child);
    let started = Clock::now();
    loop {
        if cancel.load(Ordering::SeqCst) {
            return Err("cancelled".into());
        }
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(line) => {
                let v: Value = serde_json::from_str(line.trim()).map_err(|e| {
                    format!(
                        "the server printed {:?}, not its JSON line: {e}",
                        line.trim()
                    )
                })?;
                let socket = v["socket"].as_str().ok_or_else(|| {
                    format!("the server's first line has no socket: {}", line.trim())
                })?;
                return Ok(Ready {
                    socket: PathBuf::from(socket),
                });
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                // The output ended: the process is gone (or never speaks). Give it a moment to
                // exit and its error stream a moment to be read.
                let mut status = None;
                for _ in 0..20 {
                    status = owned
                        .children
                        .last_mut()
                        .and_then(|c| c.try_wait().ok().flatten());
                    if status.is_some() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
                std::thread::sleep(Duration::from_millis(150));
                return Err(format!(
                    "the server ended before it was ready ({}): {}",
                    status.map_or("no exit status".to_owned(), |s| s.to_string()),
                    tail(&errors)
                ));
            }
        }
        if started.elapsed() > START_TIMEOUT {
            return Err("the server did not become ready in time".into());
        }
    }
}

/// Where and how to start a server on this machine.
#[derive(Clone, Debug)]
pub struct LocalSpec {
    /// The `siliconcraft` program.
    pub sc: PathBuf,
    /// The checkpoint.
    pub checkpoint: PathBuf,
    /// Run commands (`--live`).
    pub live: bool,
    /// Build each tile when it is asked for (`--on-demand`): the start is short and small, and a
    /// view of a new place waits for a pass over the design. Not with `live`.
    pub on_demand: bool,
}

/// A server on another machine, reached through `ssh -L`.
#[derive(Clone, Debug)]
pub struct RemoteSpec {
    /// The ssh program.
    pub ssh: String,
    /// The host (as ssh takes it).
    pub host: String,
    /// The run directory of the server on the host; its socket is `<dir>/session.sock`.
    pub run_dir: String,
    /// Start the server on the host first.
    pub start: Option<RemoteStart>,
}

/// How to start the server on the host.
#[derive(Clone, Debug)]
pub struct RemoteStart {
    /// The `siliconcraft` program on the host.
    pub sc: String,
    /// The checkpoint on the host.
    pub checkpoint: String,
    /// The session directory on the host for `--live` (it must not exist); `None` is read-only.
    pub live_work: Option<String>,
    /// Build each tile when it is asked for, as in [`LocalSpec::on_demand`].
    pub on_demand: bool,
}

fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn wait_for_socket(path: &Path, owned: &mut Owned, cancel: &AtomicBool) -> Result<(), String> {
    for _ in 0..400 {
        if cancel.load(Ordering::SeqCst) {
            return Err("cancelled".into());
        }
        if sc_tiles::http::Conn::connect(&sc_tiles::http::Target::Unix(path.to_owned())).is_ok() {
            return Ok(());
        }
        if let Some(child) = owned.children.last_mut()
            && let Ok(Some(status)) = child.try_wait()
        {
            return Err(format!("the ssh forward ended ({status})"));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Err("the forwarded socket never appeared".into())
}

impl Session {
    /// Starts `siliconcraft serve` on this machine for a checkpoint and connects to it.
    ///
    /// # Errors
    /// Why the server did not start or answer; nothing is left running.
    pub fn open_local(
        spec: &LocalSpec,
        repaint: Repaint,
        cancel: &AtomicBool,
    ) -> Result<Session, String> {
        Session::open_local_recording(spec, repaint, cancel, None)
    }

    /// Like [`Session::open_local`], with every answer to a request of the JSON routes kept in
    /// `record` (the export of a snapshot).
    ///
    /// # Errors
    /// The reason the server could not be started or reached.
    pub fn open_local_recording(
        spec: &LocalSpec,
        repaint: Repaint,
        cancel: &AtomicBool,
        record: Option<Arc<Recorder>>,
    ) -> Result<Session, String> {
        let mut owned = Owned::default();
        let run = tempfile::Builder::new()
            .prefix("sc-ui-run-")
            .tempdir()
            .map_err(|e| format!("cannot make a run directory: {e}"))?;
        let mut cmd = Command::new(&spec.sc);
        cmd.arg("serve")
            .arg(&spec.checkpoint)
            .arg("--run")
            .arg(run.path())
            .arg("--exit-on-stdin-close");
        if spec.live {
            let work = run.path().join("session-work");
            cmd.arg("--live").arg("--work").arg(&work);
        }
        if spec.on_demand {
            cmd.arg("--on-demand");
        }
        owned.dirs.push(run);
        let ready = start_server(&mut cmd, &mut owned, cancel)?;
        let label = spec.checkpoint.display().to_string();
        Session::connect(Api::unix(&ready.socket), owned, repaint, label, record)
    }

    /// Opens a server on another machine: an optional `ssh host siliconcraft serve ...` and the
    /// `ssh -N -L` forward of its socket.
    ///
    /// # Errors
    /// Why the server or the forward did not start; nothing is left running.
    pub fn open_remote(
        spec: &RemoteSpec,
        repaint: Repaint,
        cancel: &AtomicBool,
    ) -> Result<Session, String> {
        let mut owned = Owned::default();
        let mut remote_socket = format!("{}/session.sock", spec.run_dir.trim_end_matches('/'));
        if let Some(start) = &spec.start {
            let mut line = format!(
                "{} serve {} --run {}",
                quote(&start.sc),
                quote(&start.checkpoint),
                quote(&spec.run_dir)
            );
            if let Some(work) = &start.live_work {
                let _ = write!(line, " --live --work {}", quote(work));
            }
            if start.on_demand {
                line.push_str(" --on-demand");
            }
            line.push_str(" --exit-on-stdin-close");
            let mut cmd = Command::new(&spec.ssh);
            cmd.arg("--").arg(&spec.host).arg(line);
            let ready = start_server(&mut cmd, &mut owned, cancel)?;
            remote_socket = ready.socket.display().to_string();
        }
        // A socket path is limited to about 100 bytes: a long temporary folder falls back to /tmp.
        let mut local_dir = tempfile::Builder::new()
            .prefix("sc-ui-fwd-")
            .tempdir()
            .map_err(|e| format!("cannot make a folder for the forwarded socket: {e}"))?;
        if local_dir.path().join("session.sock").as_os_str().len() > 100 {
            local_dir = tempfile::Builder::new()
                .prefix("sc-ui-fwd-")
                .tempdir_in("/tmp")
                .map_err(|e| format!("cannot make a folder for the forwarded socket: {e}"))?;
        }
        let local = local_dir.path().join("session.sock");
        owned.dirs.push(local_dir);
        let forward = [
            "-N".to_owned(),
            "-o".to_owned(),
            "ExitOnForwardFailure=yes".to_owned(),
            "-o".to_owned(),
            "ServerAliveInterval=15".to_owned(),
            "-L".to_owned(),
            format!("{}:{remote_socket}", local.display()),
            "--".to_owned(),
            spec.host.clone(),
        ];
        let (child, input) = spawn_supervised(&spec.ssh, &forward)
            .map_err(|e| format!("cannot start {}: {e}", spec.ssh))?;
        owned.stdins.push((child.id(), input));
        owned.adopt(child);
        wait_for_socket(&local, &mut owned, cancel)?;
        Session::connect(
            Api::unix(&local),
            owned,
            repaint,
            format!("{}:{remote_socket}", spec.host),
            None,
        )
    }

    /// Connects to a server that somebody else runs on the Unix socket `path`.
    ///
    /// # Errors
    /// Why the server did not answer.
    pub fn open_socket(path: &Path, repaint: Repaint) -> Result<Session, String> {
        Session::open_socket_recording(path, repaint, None)
    }

    /// Like [`Session::open_socket`], with the answers of the JSON routes kept in `record`.
    ///
    /// # Errors
    /// The reason the server cannot be reached.
    pub fn open_socket_recording(
        path: &Path,
        repaint: Repaint,
        record: Option<Arc<Recorder>>,
    ) -> Result<Session, String> {
        Session::connect(
            Api::unix(path),
            Owned::default(),
            repaint,
            path.display().to_string(),
            record,
        )
    }

    /// Opens the snapshot in `store`, whose metadata and status have arrived. No thread runs: the
    /// requests run on the frames of the window (`replies`), and nothing changes in a snapshot, so
    /// there is no watch of the status.
    ///
    /// # Errors
    /// The metadata or the status is missing or does not agree.
    pub fn open_snapshot(store: Arc<Store>, repaint: Repaint) -> Result<Session, String> {
        let label = store.index().title.clone();
        let api = Api::snapshot(store);
        let (status, meta) = Session::first_view(&api)?;
        let shared = Arc::new(Mutex::new(Shared {
            link: Link::Up,
            status: Some(status),
            meta: Some(meta),
            history: History::default(),
            observations: Vec::new(),
            version: 1,
        }));
        if let Some(store) = api.store() {
            store.set_wake(repaint);
        }
        Ok(Session {
            api,
            shared,
            engine: Engine::Inline(Inline::default()),
            stop: Arc::new(AtomicBool::new(false)),
            next_ticket: Mutex::new(1),
            owned: Owned::default(),
            label,
        })
    }

    /// The status and the metadata of the server of `api`, which must agree.
    fn first_view(api: &Api) -> Result<(Status, ClientMeta), String> {
        let status = api.status(None).map_err(|e| e.to_string())?;
        let meta = api.meta().map_err(|e| e.to_string())?;
        if meta.cid != status.content_id {
            return Err("the server moved on while it was opened; open it again".into());
        }
        Ok((status, meta))
    }

    fn connect(
        api: Api,
        owned: Owned,
        repaint: Repaint,
        label: String,
        record: Option<Arc<Recorder>>,
    ) -> Result<Session, String> {
        let api = match record {
            Some(rec) => api.recording(rec),
            None => api,
        };
        let (status, meta) = Session::first_view(&api)?;
        let shared = Arc::new(Mutex::new(Shared {
            link: Link::Up,
            status: Some(status),
            meta: Some(meta),
            history: History::default(),
            observations: Vec::new(),
            version: 1,
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let (jobs, job_rx) = channel::<(u64, Req)>();
        let (reply_tx, replies) = channel::<(u64, Resp)>();
        let job_rx = Arc::new(Mutex::new(job_rx));
        for n in 0..2 {
            let (api, shared, job_rx, reply_tx, stop, repaint) = (
                api.clone(),
                Arc::clone(&shared),
                Arc::clone(&job_rx),
                reply_tx.clone(),
                Arc::clone(&stop),
                Arc::clone(&repaint),
            );
            std::thread::Builder::new()
                .name(format!("session-job-{n}"))
                .spawn(move || {
                    loop {
                        let next = job_rx
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .recv_timeout(Duration::from_millis(200));
                        match next {
                            Ok((ticket, req)) => {
                                let resp = serve_job(&api, &shared, req);
                                if reply_tx.send((ticket, resp)).is_err() {
                                    return;
                                }
                                repaint();
                            }
                            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                                if stop.load(Ordering::SeqCst) {
                                    return;
                                }
                            }
                            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
                        }
                    }
                })
                .map_err(|e| format!("cannot start a thread: {e}"))?;
        }
        {
            let (api, shared, stop, repaint) = (
                api.clone(),
                Arc::clone(&shared),
                Arc::clone(&stop),
                Arc::clone(&repaint),
            );
            std::thread::Builder::new()
                .name("session-watch".into())
                .spawn(move || watch(&api, &shared, &stop, &repaint))
                .map_err(|e| format!("cannot start a thread: {e}"))?;
        }
        {
            let (api, shared, stop, repaint) =
                (api.clone(), Arc::clone(&shared), Arc::clone(&stop), repaint);
            std::thread::Builder::new()
                .name("session-pulse".into())
                .spawn(move || pulse(&api, &shared, &stop, &repaint))
                .map_err(|e| format!("cannot start a thread: {e}"))?;
        }
        Ok(Session {
            api,
            shared,
            engine: Engine::Threads {
                jobs,
                replies: Mutex::new(replies),
            },
            stop,
            next_ticket: Mutex::new(1),
            owned,
            label,
        })
    }

    /// What is open, for the title.
    #[must_use]
    pub fn label(&self) -> &str {
        &self.label
    }

    /// The client of the server (for the tile source).
    #[must_use]
    pub fn api(&self) -> &Api {
        &self.api
    }

    /// The shared state, as it is now.
    #[must_use]
    pub fn shared(&self) -> Shared {
        lock(&self.shared).clone()
    }

    /// The process ids this session owns.
    #[cfg(test)]
    fn pids(&self) -> Vec<u32> {
        self.owned.pids()
    }

    /// Sends a request; the answer comes with the returned ticket from [`Session::replies`].
    pub fn request(&self, req: Req) -> u64 {
        let mut t = self
            .next_ticket
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let ticket = *t;
        *t += 1;
        match &self.engine {
            Engine::Threads { jobs, .. } => {
                let _ = jobs.send((ticket, req));
            }
            Engine::Inline(q) => q.push(ticket, req),
        }
        ticket
    }

    /// The answers that arrived since the last call.
    pub fn replies(&self) -> Vec<(u64, Resp)> {
        match &self.engine {
            Engine::Threads { replies, .. } => replies
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .try_iter()
                .collect(),
            Engine::Inline(q) => q.run(&self.api, &self.shared),
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod event_text_tests {
    use super::event_text;
    use serde_json::json;

    #[test]
    fn stream_events_read_as_short_lines() {
        let t = |v| event_text(&v);
        assert_eq!(
            t(json!({"kind": "step_begin", "step": "s1", "command": "place.global"})),
            "start s1 (place.global)"
        );
        assert_eq!(
            t(
                json!({"kind": "open", "step": "s1", "id": 3, "parent": null,
                "span": {"phase": {"name": "global", "unit": "iterations", "total": 0}}})
            ),
            "begin s1 global"
        );
        assert_eq!(
            t(json!({"kind": "open", "step": "s1", "id": 4, "parent": 3,
                "span": {"unit": {"key": "m1"}}})),
            "begin s1 unit m1"
        );
        assert_eq!(
            t(json!({"kind": "close", "step": "s1", "id": 3})),
            "end s1 #3"
        );
        assert_eq!(
            t(json!({"kind": "count", "step": "s1", "done": 2, "total": 9})),
            "s1: 2 of 9"
        );
        assert_eq!(
            t(
                json!({"kind": "row", "step": "s1", "row_kind": "k.iter", "iter": 4,
                "limit": null, "values": [1.0]})
            ),
            "s1 k.iter 4"
        );
        assert_eq!(
            t(json!({"kind": "stop", "step": "s1", "row_kind": "k.iter", "code": "done"})),
            "s1 k.iter stopped: done"
        );
        assert_eq!(
            t(
                json!({"kind": "metric", "step": "s1", "seq": 0, "iter": null, "name": "m", "value": 1.5})
            ),
            "s1 m = 1.5"
        );
        assert_eq!(t(json!({"kind": "step_end", "step": "s1"})), "end s1");
    }
}
