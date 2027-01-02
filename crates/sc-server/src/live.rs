//! A live session: one worker thread owns the `Session`, one builder thread keeps the pyramid in
//! step with it, and a bounded ring keeps the live events.
//!
//! - The worker runs one job at a time: a command, an undo or a redo. A job that arrives while
//!   another runs is refused (`busy`), never queued. The queries of the routes do not touch the
//!   session; they read the snapshot of the published view.
//! - After a job that changed the design the worker hands the new snapshot to the builder. The
//!   builder builds the pyramid in the background (the latest snapshot wins when several wait),
//!   names it by its content id and publishes it as the next view of the hub.
//! - The ring of observations holds the last `observation_ring` events of the stream of the
//!   session (`sc_app::stream::StreamEvent`) with increasing numbers. It is bounded by its count
//!   only.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::thread::JoinHandle;

use craft_api::diag::Diagnostic;
use craft_db::Snapshot;
use hyper::StatusCode;
use sc_app::Registry;
use sc_app::codes::SERVE_REBUILD;
use sc_app::flow::{Step, StepPath};
use sc_app::prepare::RunOptions;
use sc_app::session::{
    ActionClass, ActionKey, CancelHandle, InteractiveAdmissionError, InteractiveDisposition,
    InteractiveReadiness, InteractiveRecovery, ReplayDisposition, Session, SessionHistoryPolicy,
    StateKey,
};
use sc_app::stream::{SpanKind, StreamEvent, StreamListener};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use tokio::sync::oneshot;

use crate::NoteFn;
use crate::api::ApiError;
use crate::hub::{Hub, OwnedFile, lock};

/// What `--live` needs.
pub struct LiveOptions {
    /// The commands the session can run.
    pub registry: Arc<Registry>,
    /// The options of every command (build, worker pins, `--set` values, hermetic).
    pub options: RunOptions,
    /// The run directory of the session: checkpoints and scratch folders of the commands. It must
    /// not exist yet.
    pub work: PathBuf,
    /// The most accepted commands the session keeps (and can undo).
    pub history_commands: usize,
    /// The most stream events the ring keeps.
    pub observations: usize,
    /// Faults the tests of the guards inject into this server (none by default).
    pub hooks: Arc<Hooks>,
}

/// Faults injected into one server, for the tests of its guards. Each is armed for the next job or
/// the next build of this server only, so servers of one process never see each other's faults.
/// Nothing arms them in a product build.
#[cfg_attr(
    not(feature = "testing"),
    allow(
        dead_code,
        reason = "read only by the injected faults of a testing build"
    )
)]
#[derive(Debug, Default)]
pub struct Hooks {
    panic_job: AtomicBool,
    panic_build: AtomicBool,
}

#[cfg(feature = "testing")]
impl Hooks {
    /// Makes the next job of the session thread panic.
    pub fn panic_next_job(&self) {
        self.panic_job.store(true, Ordering::SeqCst);
    }

    /// Makes the next build of a pyramid panic.
    pub fn panic_next_build(&self) {
        self.panic_build.store(true, Ordering::SeqCst);
    }
}

/// The state a command or an action is issued against, as clients send it.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct StateKeyJson {
    /// The server process the key was read from; a key of another process is stale.
    instance: String,
    design: u64,
    generation: u32,
    epoch: u64,
}

/// The state of undo and redo, as clients send it.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ActionKeyJson {
    state: StateKeyJson,
    revision: u64,
}

impl From<StateKeyJson> for StateKey {
    fn from(k: StateKeyJson) -> Self {
        StateKey {
            design: k.design,
            generation: k.generation,
            epoch: k.epoch,
        }
    }
}

impl From<ActionKeyJson> for ActionKey {
    fn from(k: ActionKeyJson) -> Self {
        ActionKey {
            state: k.state.into(),
            revision: k.revision,
        }
    }
}

/// The body of `POST /v1/command`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CommandBody {
    command: String,
    #[serde(default = "empty_object")]
    params: Value,
    #[serde(default)]
    knobs: Map<String, Value>,
    expected: StateKeyJson,
}

fn empty_object() -> Value {
    Value::Object(Map::new())
}

/// The body of `POST /v1/undo` and `POST /v1/redo`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ActionBody {
    expected: ActionKeyJson,
}

enum JobKind {
    Command(CommandBody),
    Action(ActionBody, bool),
}

enum Job {
    Command(CommandBody, oneshot::Sender<Result<Value, ApiError>>),
    Undo(ActionBody, oneshot::Sender<Result<Value, ApiError>>),
    Redo(ActionBody, oneshot::Sender<Result<Value, ApiError>>),
}

/// What the routes may read about the session without asking the worker.
struct Mirror {
    key: Option<StateKey>,
    command_state: Option<ActionKey>,
    readiness: InteractiveReadiness,
    history: Vec<Value>,
    max_commands: usize,
    running: Option<&'static str>,
    /// Set when the session thread panicked; no job runs after that.
    failed: Option<String>,
}

fn state_key_json(k: &StateKey, instance: &str) -> Value {
    json!({"instance": instance, "design": k.design, "generation": k.generation, "epoch": k.epoch})
}

fn action_key_json(k: &ActionKey, instance: &str) -> Value {
    json!({"state": state_key_json(&k.state, instance), "revision": k.revision})
}

/// A key that another server process issued: its numbers start at the same values in every
/// process, so only the instance tells it from one of this process.
fn foreign(instance: &str, own: &str) -> Option<ApiError> {
    (instance != own).then(|| {
        rejected(
            StatusCode::CONFLICT,
            "stale_state",
            "the key was issued by another server process",
        )
    })
}

fn readiness_name(r: InteractiveReadiness) -> &'static str {
    match r {
        InteractiveReadiness::Ready => "ready",
        InteractiveReadiness::RecoveryBaselinePending => "recovery_baseline_pending",
        InteractiveReadiness::InvalidCurrent => "invalid_current",
        InteractiveReadiness::Unavailable => "unavailable",
    }
}

/// The accepted commands of the history, for `GET /v1/history`.
fn history_rows(session: &Session) -> Vec<Value> {
    let Some(history) = session.interactive_history() else {
        return Vec::new();
    };
    history
        .records()
        .iter()
        .map(|r| {
            let step: Value = serde_json::from_slice(r.encoded_replay()).unwrap_or(Value::Null);
            json!({
                "sequence": r.sequence,
                "parent": r.parent,
                "command": step["step"]["command"],
                "disposition": match r.disposition {
                    ReplayDisposition::Applied => "applied",
                    ReplayDisposition::Undone => "undone",
                    ReplayDisposition::Abandoned => "abandoned",
                },
                "action": match r.action {
                    ActionClass::TransparentQuery => "query",
                    ActionClass::UndoableMutation => "undoable",
                    ActionClass::Barrier(_) => "barrier",
                },
            })
        })
        .collect()
}

fn refresh(session: &Session, mirror: &Mutex<Mirror>) {
    let state = session.interactive_state();
    let history = history_rows(session);
    let mut m = lock(mirror);
    m.key = state.key;
    m.command_state = state.command_state;
    m.readiness = state.readiness;
    m.history = history;
}

/// The ring of stream events.
pub(crate) struct Ring {
    inner: Mutex<RingInner>,
}

struct RingInner {
    /// The number of the next event; the first event is 1.
    next: u64,
    items: VecDeque<(u64, StreamEvent)>,
    cap: usize,
    /// The ids of the units that are open: the ring holds rows, stops, phases and diagnostics,
    /// not units, so a unit's open and its close are left out. At most `MAX_OPEN_UNITS` (an id
    /// beyond it is not tracked, and its close is then held like any other close; the view
    /// ignores a close it has no open for).
    units: HashSet<u64>,
}

/// The open units the ring tracks to leave their closes out.
const MAX_OPEN_UNITS: usize = 65_536;

impl Ring {
    pub(crate) fn new(cap: usize) -> Self {
        Self {
            inner: Mutex::new(RingInner {
                next: 1,
                items: VecDeque::new(),
                cap: cap.max(1),
                units: HashSet::new(),
            }),
        }
    }

    /// The events after number `after`, at most `limit`: the page, the number to ask next and the
    /// number of the oldest event that is still held (0 when none is).
    pub(crate) fn page(&self, after: u64, limit: usize) -> (Vec<(u64, StreamEvent)>, u64, u64) {
        let r = lock(&self.inner);
        let first = r.items.front().map_or(0, |(n, _)| *n);
        let items: Vec<(u64, StreamEvent)> = r
            .items
            .iter()
            .filter(|(n, _)| *n > after)
            .take(limit)
            .cloned()
            .collect();
        let next = items.last().map_or(after, |(n, _)| *n);
        (items, next, first)
    }
}

impl StreamListener for Ring {
    fn event(&self, e: &StreamEvent) {
        let mut r = lock(&self.inner);
        match e {
            StreamEvent::Open {
                id,
                span: SpanKind::Unit { .. },
                ..
            } => {
                if r.units.len() < MAX_OPEN_UNITS {
                    r.units.insert(*id);
                }
                return;
            }
            StreamEvent::Close { id, .. } if r.units.remove(id) => return,
            _ => {}
        }
        let n = r.next;
        r.next += 1;
        if r.items.len() == r.cap {
            r.items.pop_front();
        }
        r.items.push_back((n, e.clone()));
    }
}

/// The builder thread's mailbox.
struct Builder {
    state: Mutex<BuildState>,
    changed: Condvar,
}

struct BuildState {
    pending: Option<Arc<Snapshot>>,
    active: bool,
    closed: bool,
}

/// What the builder needs to build and publish a pyramid.
struct BuildCtx {
    folder: PathBuf,
    threads: usize,
    hub: Arc<Hub>,
    /// Where notes of a build go as they happen (set when the server starts to serve).
    note: Mutex<Option<NoteFn>>,
    /// The last failed build, until a build succeeds.
    error: Mutex<Option<Value>>,
    /// The files of the live views by path, so views of one content id share one file.
    files: Mutex<HashMap<PathBuf, Weak<OwnedFile>>>,
    #[cfg_attr(
        not(feature = "testing"),
        allow(
            dead_code,
            reason = "read only by the injected faults of a testing build"
        )
    )]
    hooks: Arc<Hooks>,
}

fn panic_text(e: &(dyn std::any::Any + Send)) -> String {
    e.downcast_ref::<&str>()
        .map(|s| (*s).to_owned())
        .or_else(|| e.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "a panic".to_owned())
}

impl BuildCtx {
    fn say(&self, d: Diagnostic) {
        if let Some(note) = lock(&self.note).as_ref() {
            note(d);
        }
    }

    fn fail(&self, code: &str, message: &str) {
        let epoch = self.hub.current().epoch;
        *lock(&self.error) = Some(json!({"code": code, "message": message, "epoch": epoch}));
    }

    /// The file object of `path`, shared with every live view that has the same file.
    fn file(&self, path: PathBuf) -> Arc<OwnedFile> {
        let mut files = lock(&self.files);
        files.retain(|_, w| w.strong_count() > 0);
        if let Some(f) = files.get(&path).and_then(Weak::upgrade) {
            return f;
        }
        let f = Arc::new(OwnedFile(path.clone()));
        files.insert(path, Arc::downgrade(&f));
        f
    }

    fn build_one(&self, snapshot: Arc<Snapshot>) {
        #[cfg(feature = "testing")]
        assert!(
            !self.hooks.panic_build.swap(false, Ordering::SeqCst),
            "injected builder panic"
        );
        match crate::pyramid::build_by_content(&self.folder, &snapshot.design, self.threads) {
            Ok(p) => {
                for n in p.notes {
                    self.say(n);
                }
                *lock(&self.error) = None;
                // Views that have this content id share the file; a pyramid with the content id
                // of the current view is not published and its file goes when `file` is dropped.
                let file = self.file(p.path);
                self.hub.publish(snapshot, Arc::new(p.archive), Some(file));
            }
            Err(d) => {
                let text = format!("{} ({})", d.message, d.code().as_str());
                self.fail(SERVE_REBUILD.as_str(), &text);
                self.say(Diagnostic::new(SERVE_REBUILD, text));
            }
        }
    }
}

impl Builder {
    fn schedule(&self, snapshot: Arc<Snapshot>) {
        let mut s = lock(&self.state);
        s.pending = Some(snapshot);
        self.changed.notify_all();
    }

    fn building(&self) -> bool {
        let s = lock(&self.state);
        s.pending.is_some() || s.active
    }

    fn close(&self) {
        lock(&self.state).closed = true;
        self.changed.notify_all();
    }

    fn run(&self, ctx: &BuildCtx) {
        loop {
            let snapshot = {
                let mut s = lock(&self.state);
                loop {
                    if s.closed {
                        return;
                    }
                    if let Some(p) = s.pending.take() {
                        s.active = true;
                        break p;
                    }
                    s = self
                        .changed
                        .wait(s)
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                }
            };
            // A panic of one build must not leave `building` set for ever.
            let built = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                ctx.build_one(snapshot);
            }));
            if let Err(e) = built {
                let text = format!("the pyramid build panicked: {}", panic_text(&*e));
                ctx.fail(SERVE_REBUILD.as_str(), &text);
                ctx.say(Diagnostic::new(SERVE_REBUILD, text));
            }
            let mut s = lock(&self.state);
            s.active = false;
            self.changed.notify_all();
        }
    }
}

/// The live session of a server.
pub(crate) struct Live {
    busy: Arc<AtomicBool>,
    jobs: Mutex<Option<mpsc::Sender<Job>>>,
    cancel: CancelHandle,
    mirror: Arc<Mutex<Mirror>>,
    ring: Arc<Ring>,
    builder: Arc<Builder>,
    build: Arc<BuildCtx>,
    threads: Mutex<Vec<JoinHandle<()>>>,
    instance: String,
}

fn spawn(name: &str, f: impl FnOnce() + Send + 'static) -> std::io::Result<JoinHandle<()>> {
    std::thread::Builder::new().name(name.to_owned()).spawn(f)
}

/// The session thread's state.
struct Worker {
    session: Session,
    options: RunOptions,
    cancel: CancelHandle,
    mirror: Arc<Mutex<Mirror>>,
    builder: Arc<Builder>,
    hub: Arc<Hub>,
    busy: Arc<AtomicBool>,
    counter: u64,
    instance: String,
    #[cfg_attr(
        not(feature = "testing"),
        allow(
            dead_code,
            reason = "read only by the injected faults of a testing build"
        )
    )]
    hooks: Arc<Hooks>,
}

fn rejected(status: StatusCode, code: &'static str, message: &str) -> ApiError {
    ApiError::new(status, code, message)
}

/// A refused admission as an error of the route.
fn admission(e: InteractiveAdmissionError) -> ApiError {
    match e {
        InteractiveAdmissionError::StaleState => rejected(
            StatusCode::CONFLICT,
            "stale_state",
            "the state of the session changed since `expected` was read",
        ),
        InteractiveAdmissionError::StaleCommandState => rejected(
            StatusCode::CONFLICT,
            "stale_command_state",
            "the history of the session changed since `expected` was read",
        ),
        InteractiveAdmissionError::HistoryCapacity => rejected(
            StatusCode::CONFLICT,
            "history_full",
            "the history holds the most accepted commands it may keep",
        ),
        InteractiveAdmissionError::Diagnostic(d) => {
            let mut e = ApiError::new(StatusCode::BAD_REQUEST, "refused", &d.message);
            e.extra = serde_json::to_value(&*d).ok();
            e
        }
    }
}

fn knob(value: Value) -> Result<craft_api::knob::KnobValue, ApiError> {
    use craft_api::knob::KnobValue;
    let bad = |m: &str| ApiError::bad(m);
    Ok(match value {
        Value::Bool(v) => KnobValue::Bool(v),
        Value::Number(v) => match v.as_i64() {
            Some(i) => KnobValue::Int(i),
            None => KnobValue::Float(
                v.as_f64()
                    .ok_or_else(|| bad("a knob number is not representable"))?,
            ),
        },
        Value::String(v) => KnobValue::Str(v),
        Value::Object(map) => KnobValue::Map(
            map.into_iter()
                .map(|(k, v)| {
                    v.as_str()
                        .map(|v| (k, v.to_owned()))
                        .ok_or_else(|| bad("the values of a knob map are strings"))
                })
                .collect::<Result<_, _>>()?,
        ),
        _ => {
            return Err(bad(
                "a knob is a boolean, a number, a string or a map of strings",
            ));
        }
    })
}

impl Worker {
    fn run(mut self, rx: &mpsc::Receiver<Job>) {
        // The snapshot last handed to the builder (or published): a change is what differs from it.
        let mut scheduled = self.hub.current().snapshot.clone();
        while let Ok(job) = rx.recv() {
            let (reply, kind) = match job {
                Job::Command(body, reply) => (reply, JobKind::Command(body)),
                Job::Undo(body, reply) => (reply, JobKind::Action(body, false)),
                Job::Redo(body, reply) => (reply, JobKind::Action(body, true)),
            };
            let failed = lock(&self.mirror).failed.clone();
            let result = if let Some(why) = failed {
                Err(rejected(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "session_failed",
                    &format!("the session stopped after a panic: {why}"),
                ))
            } else {
                let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    #[cfg(feature = "testing")]
                    assert!(
                        !self.hooks.panic_job.swap(false, Ordering::SeqCst),
                        "injected session panic"
                    );
                    match kind {
                        JobKind::Command(body) => self.command(body),
                        JobKind::Action(body, redo) => self.action(&body, redo),
                    }
                }));
                ran.unwrap_or_else(|e| {
                    let why = panic_text(&*e);
                    lock(&self.mirror).failed = Some(why.clone());
                    Err(rejected(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "session_panicked",
                        &format!("the session panicked: {why}"),
                    ))
                })
            };
            refresh(&self.session, &self.mirror);
            lock(&self.mirror).running = None;
            let snapshot = self.session.db().capture_view();
            if !Arc::ptr_eq(&snapshot, &scheduled) {
                scheduled = Arc::clone(&snapshot);
                self.builder.schedule(snapshot);
            }
            // Free the slot before the reply, so a client may send its next job at once.
            self.busy.store(false, Ordering::SeqCst);
            let _ = reply.send(result);
        }
    }

    fn report(&self, result: &sc_app::session::InteractiveResult) -> Value {
        let instance = self.instance.as_str();
        json!({
            "outcome": match result.disposition {
                InteractiveDisposition::Accepted => "accepted",
                InteractiveDisposition::Rejected => "rejected",
            },
            "recovery": match result.recovery {
                InteractiveRecovery::NotNeeded => "not_needed",
                InteractiveRecovery::Restored => "restored",
                InteractiveRecovery::Failed => "failed",
            },
            "readiness": readiness_name(result.readiness),
            "key": result.key.as_ref().map(|k| state_key_json(k, instance)),
            "command_state": result.command_state.as_ref().map(|k| action_key_json(k, instance)),
            "output": result.output,
            "diagnostics": result.diagnostics,
            "metrics": result.metrics,
            "sink_error": result.sink_error,
        })
    }

    fn command(&mut self, body: CommandBody) -> Result<Value, ApiError> {
        if let Some(e) = foreign(&body.expected.instance, &self.instance) {
            return Err(e);
        }
        let mut options = self.options.clone();
        for (name, value) in body.knobs {
            options.set.push((name, knob(value)?));
        }
        self.counter += 1;
        let path = StepPath::parse(&format!("session_command.c{}", self.counter))
            .map_err(|d| ApiError::bad(&d.message))?;
        if !body.params.is_object() {
            return Err(ApiError::bad("`params` is a JSON object"));
        }
        let step = Step {
            path,
            command: body.command,
            params: body.params,
            knobs: toml::Table::new(),
            pipeline: None,
            enabled: true,
            input: None,
            pre: Vec::new(),
            post: Vec::new(),
        };
        lock(&self.mirror).running = Some("command");
        self.cancel.clear();
        let result = self
            .session
            .run_interactive(body.expected.into(), step, &options, &mut [])
            .map_err(admission)?;
        Ok(self.report(&result))
    }

    fn action(&mut self, body: &ActionBody, redo: bool) -> Result<Value, ApiError> {
        if let Some(e) = foreign(&body.expected.state.instance, &self.instance) {
            return Err(e);
        }
        lock(&self.mirror).running = Some(if redo { "redo" } else { "undo" });
        let expected: ActionKey = body.expected.clone().into();
        let result = if redo {
            self.session.redo_interactive(expected)
        } else {
            self.session.undo_interactive(expected)
        }
        .map_err(admission)?;
        Ok(self.report(&result))
    }
}

impl Live {
    /// Starts the worker and the builder over `session`, which listens to `ring` and can be
    /// cancelled through `cancel`.
    #[allow(
        clippy::too_many_arguments,
        reason = "the session, its handles, the options and the places the server works in"
    )]
    pub(crate) fn start(
        mut session: Session,
        cancel: CancelHandle,
        ring: Arc<Ring>,
        opts: &LiveOptions,
        hub: Arc<Hub>,
        folder: PathBuf,
        threads: usize,
        instance: String,
    ) -> Result<Live, Diagnostic> {
        let policy = SessionHistoryPolicy::new(opts.history_commands)?;
        session.enable_interactive(policy)?;
        let mirror = Arc::new(Mutex::new(Mirror {
            key: None,
            command_state: None,
            readiness: InteractiveReadiness::Unavailable,
            history: Vec::new(),
            max_commands: policy.max_accepted_commands,
            running: None,
            failed: None,
        }));
        refresh(&session, &mirror);
        let builder = Arc::new(Builder {
            state: Mutex::new(BuildState {
                pending: None,
                active: false,
                closed: false,
            }),
            changed: Condvar::new(),
        });
        let build = Arc::new(BuildCtx {
            folder,
            threads,
            hub: Arc::clone(&hub),
            note: Mutex::new(None),
            error: Mutex::new(None),
            files: Mutex::new(HashMap::new()),
            hooks: Arc::clone(&opts.hooks),
        });
        let busy = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel::<Job>();
        let io_err = |e: std::io::Error| {
            Diagnostic::new(
                sc_app::codes::SERVE_START,
                format!("cannot start a session thread: {e}"),
            )
        };
        let builder_thread = {
            let (builder, build) = (Arc::clone(&builder), Arc::clone(&build));
            spawn("sc-serve-build", move || builder.run(&build)).map_err(io_err)?
        };
        let worker = Worker {
            session,
            options: opts.options.clone(),
            cancel: cancel.clone(),
            mirror: Arc::clone(&mirror),
            builder: Arc::clone(&builder),
            hub,
            busy: Arc::clone(&busy),
            counter: 0,
            instance: instance.clone(),
            hooks: Arc::clone(&opts.hooks),
        };
        let worker_thread = spawn("sc-serve-session", move || worker.run(&rx)).map_err(io_err)?;
        Ok(Live {
            busy,
            jobs: Mutex::new(Some(tx)),
            cancel,
            mirror,
            ring,
            builder,
            build,
            threads: Mutex::new(vec![builder_thread, worker_thread]),
            instance,
        })
    }

    /// Runs one job and waits for its result. A job that arrives while another runs is refused.
    async fn submit(
        &self,
        make: impl FnOnce(oneshot::Sender<Result<Value, ApiError>>) -> Job,
    ) -> Result<Value, ApiError> {
        if self
            .busy
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Err(rejected(
                StatusCode::CONFLICT,
                "busy",
                "a command is running; commands are not queued",
            ));
        }
        let (tx, rx) = oneshot::channel();
        let sent = lock(&self.jobs)
            .as_ref()
            .map(|jobs| jobs.send(make(tx)).is_ok());
        if sent != Some(true) {
            self.busy.store(false, Ordering::SeqCst);
            return Err(rejected(
                StatusCode::SERVICE_UNAVAILABLE,
                "unavailable",
                "the session has ended",
            ));
        }
        rx.await.unwrap_or_else(|_| {
            Err(rejected(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal",
                "the session ended while the command ran",
            ))
        })
    }

    pub(crate) async fn command(&self, body: CommandBody) -> Result<Value, ApiError> {
        self.submit(|tx| Job::Command(body, tx)).await
    }

    pub(crate) async fn undo(&self, body: ActionBody) -> Result<Value, ApiError> {
        self.submit(|tx| Job::Undo(body, tx)).await
    }

    pub(crate) async fn redo(&self, body: ActionBody) -> Result<Value, ApiError> {
        self.submit(|tx| Job::Redo(body, tx)).await
    }

    /// Cancels the running command.
    pub(crate) fn cancel(&self) -> Result<(), ApiError> {
        if !self.busy.load(Ordering::SeqCst) {
            return Err(rejected(
                StatusCode::CONFLICT,
                "not_running",
                "no command is running",
            ));
        }
        self.cancel.request();
        Ok(())
    }

    /// The session part of `GET /v1/status`.
    pub(crate) fn status(&self) -> Value {
        let m = lock(&self.mirror);
        json!({
            "activity": m.running.unwrap_or("idle"),
            "building": self.builder.building(),
            "readiness": readiness_name(m.readiness),
            "key": m.key.as_ref().map(|k| state_key_json(k, &self.instance)),
            "command_state": m.command_state.as_ref().map(|k| action_key_json(k, &self.instance)),
            "build_error": lock(&self.build.error).clone(),
            "failed": m.failed,
        })
    }

    /// `GET /v1/history`.
    pub(crate) fn history(&self) -> Value {
        let m = lock(&self.mirror);
        json!({
            "max_accepted_commands": m.max_commands,
            "records": m.history,
            "command_state": m.command_state.as_ref().map(|k| action_key_json(k, &self.instance)),
        })
    }

    pub(crate) fn ring(&self) -> &Ring {
        &self.ring
    }

    /// Where the notes and errors of the builds go from now on.
    pub(crate) fn set_note(&self, note: NoteFn) {
        *lock(&self.build.note) = Some(note);
    }

    /// Stops the worker and the builder and waits for them. A command that runs is cancelled.
    pub(crate) fn shutdown(&self) {
        self.cancel.request();
        lock(&self.jobs).take();
        self.builder.close();
        for t in lock(&self.threads).drain(..) {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open(id: u64, span: SpanKind) -> StreamEvent {
        StreamEvent::Open {
            step: "s".into(),
            id,
            parent: None,
            span,
        }
    }

    fn close(id: u64) -> StreamEvent {
        StreamEvent::Close {
            step: "s".into(),
            id,
        }
    }

    #[test]
    fn the_ring_holds_no_unit_events() {
        let ring = Ring::new(16);
        let phase = SpanKind::Phase {
            name: "optimise".into(),
            unit: "jobs".into(),
            total: 0,
        };
        ring.event(&open(1, phase));
        ring.event(&open(2, SpanKind::Unit { key: "alu".into() }));
        ring.event(&open(3, SpanKind::Unit { key: "lsu".into() }));
        ring.event(&close(2));
        ring.event(&close(3));
        ring.event(&close(1));
        let (items, _, _) = ring.page(0, 16);
        let got: Vec<&StreamEvent> = items.iter().map(|(_, e)| e).collect();
        assert_eq!(got.len(), 2, "{got:?}");
        assert!(matches!(
            got[0],
            StreamEvent::Open {
                id: 1,
                span: SpanKind::Phase { .. },
                ..
            }
        ));
        assert!(matches!(got[1], StreamEvent::Close { id: 1, .. }));
        assert!(lock(&ring.inner).units.is_empty(), "the ids are released");
    }
}
