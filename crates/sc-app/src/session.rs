//! Sessions and the flow runner.
//!
//! A [`Session`] owns the command context and the step store. [`Session::run_prepared`] runs
//! the selected steps of a checked flow one after the other and sends their events and metrics
//! to the sinks.

use std::any::Any;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use sc_api::diag::{Diagnostic, Severity};
use sc_api::event::{Event, EventBody, Metric, SeqDiag, StepStatus};
use sc_api::fact::FactSet;
use sc_api::knob::{KnobValue, KnobValues};
use sc_api::live::{Live, LiveEvent, LiveListener};
use sc_db::Db;
use sc_kernel::job::Progress;
use sc_kernel::{Ctx, Env, Job, guard};
use serde_json::Value;

use crate::buildid::BuildId;
use crate::codes;
use crate::contract;
use crate::flow::{Flow, Hook, Step};
use crate::prepare::{Prepared, RunOptions, prepare};
use crate::registry::Registry;
use crate::sink::{Sink, io_error};
use crate::store::{CheckpointStore, Loaded, StepStore};
use crate::view::metadata::FrozenMetadataPolicy;
use crate::view::{PublicationKind, PublishOutcome, ViewPublisher};
use sc_view::SessionId;
use sc_worker::Workers;

mod interactive;
mod interactive_actions;
mod interactive_history;
pub use interactive::{
    InteractiveAdmissionError, InteractiveDisposition, InteractiveReadiness, InteractiveRecovery,
    InteractiveResult,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExecutionAccess {
    ReadWrite,
    DesignReadOnly,
}
pub use interactive_history::{
    AcceptedRecord, ActionBarrier, ActionClass, DEFAULT_MAX_ACCEPTED_COMMANDS, RecordedBuild,
    ReplayDisposition, ReplayEnvelope, ReplayExecution, SessionHistory, SessionHistoryPolicy,
    StoredOrigin, UndoBarrier, UndoEvidence,
};

/// Transient in-process publication status. It never enters deterministic command events.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionViewStatus {
    Detached,
    Publication(PublishOutcome),
    Ineligible,
    Ended,
}

struct SessionViews {
    publisher: ViewPublisher,
    session: SessionId,
    design: u64,
    source: sc_db::DbSourceIdentity,
    policy: FrozenMetadataPolicy,
    kind: PublicationKind,
    status: SessionViewStatus,
}
impl SessionViews {
    fn source_changed(&mut self, db: &mut Db) {
        if self.status == SessionViewStatus::Ended {
            return;
        }
        let source = db.source_identity();
        if self.source.same_db(&source) {
            return;
        }
        let Some(design) = self.design.checked_add(1) else {
            self.publisher.finish();
            self.status = SessionViewStatus::Ended;
            return;
        };
        self.design = design;
        self.source = source;
        db.configure_view_accounting(self.policy.accounting_work());
    }
    fn publish(&mut self, db: &Db, kind: PublicationKind) {
        if self.status == SessionViewStatus::Ended {
            return;
        }
        self.kind = kind;
        self.status = SessionViewStatus::Publication(self.publisher.try_publish_metadata(
            db,
            self.session,
            self.design,
            kind,
        ));
    }
    fn invalidate(&mut self) {
        if self.status == SessionViewStatus::Ended {
            return;
        }
        self.publisher.invalidate_current();
        self.status = SessionViewStatus::Ineligible;
    }
}

/// What a run did.
#[derive(Debug, Clone, PartialEq)]
pub struct RunReport {
    /// The steps that started, with how each ended, in run order.
    pub steps: Vec<(String, StepStatus)>,
    /// The output of each step command that ran to the end, by step path.
    pub outputs: Vec<(String, Value)>,
    /// True if every step that started ended `Ok` or `Disabled`.
    pub ok: bool,
}

/// Lets another thread cancel the command that a session is running.
///
/// Give a clone to [`Session::with_cancel`]. [`CancelHandle::request`] cancels the job of
/// the running step (see [`Job::cancel`]); a command stops only if it checks its job. A
/// request made before the next step starts cancels that step as soon as its job exists,
/// until [`CancelHandle::clear`].
#[derive(Debug, Clone, Default)]
pub struct CancelHandle(Arc<std::sync::Mutex<CancelState>>);

#[derive(Debug, Default)]
struct CancelState {
    /// The job of the latest step that has one, with the path of that step.
    job: Option<(Job, String)>,
    requested: bool,
}

impl CancelHandle {
    fn state(&self) -> std::sync::MutexGuard<'_, CancelState> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Cancels the running job, or the next one if none runs.
    pub fn request(&self) {
        let mut s = self.state();
        s.requested = true;
        if let Some((j, _)) = &s.job {
            j.cancel();
        }
    }

    /// True after [`CancelHandle::request`] and before [`CancelHandle::clear`].
    #[must_use]
    pub fn requested(&self) -> bool {
        self.state().requested
    }

    /// Forgets the request and the job of the last step.
    pub fn clear(&self) {
        let mut s = self.state();
        s.requested = false;
        s.job = None;
    }

    /// The step path and the work done and expected total of the job of the latest step
    /// that has a job. Between the `StepBegin` of a step and its job, and after a step
    /// ended, it still reports the previous step, so a caller compares the path with the
    /// step it shows. Any thread may call it; it only reads counters.
    #[must_use]
    pub fn job_progress(&self) -> Option<(String, Progress)> {
        let s = self.state();
        let (job, step) = s.job.as_ref()?;
        Some((step.clone(), job.progress()))
    }

    fn attach(&self, job: &Job, step: &str) {
        let mut s = self.state();
        if s.requested {
            job.cancel();
        }
        s.job = Some((job.clone(), step.to_owned()));
    }
}

/// Sends every live event to each listener, in the order of the list.
pub struct FanOut(pub Vec<Arc<dyn LiveListener>>);

impl LiveListener for FanOut {
    fn live(&self, e: &LiveEvent) {
        for l in &self.0 {
            l.live(e);
        }
    }
}

/// The sinks of a run that goes on over several calls of [`Session::run_in`]. They are
/// finished once, by [`OpenRun::finish`].
pub struct OpenRun {
    sinks: Vec<Box<dyn Sink>>,
    /// The resume input of the first selected step, read before the run directory was claimed.
    start: Option<Loaded>,
    /// The check that [`crate::run::open_execution`] made of its flow, for `execute`.
    checked: Option<Prepared>,
}

impl std::fmt::Debug for OpenRun {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenRun")
            .field("sinks", &self.sinks.len())
            .finish_non_exhaustive()
    }
}

impl OpenRun {
    /// A run over `sinks` with a resume input for the first call of [`Session::run_in`].
    pub(crate) fn new(
        sinks: Vec<Box<dyn Sink>>,
        start: Option<Loaded>,
        checked: Option<Prepared>,
    ) -> OpenRun {
        OpenRun {
            sinks,
            start,
            checked,
        }
    }

    /// The check that [`crate::run::open_execution`] made of its flow, once, so a driver
    /// runs that flow with [`Session::run_in_prepared`] and reads its input files once.
    pub fn take_checked(&mut self) -> Option<Prepared> {
        self.checked.take()
    }

    /// The sinks, for the notes of the start of a run.
    pub(crate) fn sinks_mut(&mut self) -> &mut [Box<dyn Sink>] {
        &mut self.sinks
    }

    /// Calls `finish` on every sink and returns the first error.
    ///
    /// # Errors
    /// The first error of a sink.
    pub fn finish(mut self) -> Result<(), Diagnostic> {
        finish_all(&mut self.sinks)
    }
}

/// A command context, a step store and the registry they work with.
pub struct Session {
    build: BuildId,
    cancel: Option<CancelHandle>,
    live: Option<Arc<dyn LiveListener>>,
    reg: Arc<Registry>,
    ctx: Ctx,
    store: Box<dyn StepStore>,
    workers: Arc<Workers>,
    scratch: Scratch,
    views: Option<SessionViews>,
    accepted: Option<interactive::AcceptedSeed>,
    interactive: Option<SessionHistory>,
    recovery: interactive::RecoveryState,
    failed_checkpoint: Option<sc_db::CommandCheckpoint>,
    observations: Option<crate::view::telemetry::TelemetryWriter>,
}

/// The folder that holds the scratch folders of the steps. Without a work directory it is a
/// temporary folder that the first step creates and the session removes when it is dropped.
enum Scratch {
    Temp(Option<tempfile::TempDir>),
    Dir(PathBuf),
}

impl Scratch {
    /// The root, creating the temporary folder if it does not exist yet.
    fn root(&mut self) -> Result<&Path, Diagnostic> {
        match self {
            Scratch::Temp(t) => {
                if t.is_none() {
                    *t =
                        Some(tempfile::tempdir().map_err(|e| {
                            io_error("create", Path::new("a temporary folder"), &e)
                        })?);
                }
                Ok(t.as_ref().map_or(Path::new(""), tempfile::TempDir::path))
            }
            Scratch::Dir(d) => Ok(d),
        }
    }
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session").finish_non_exhaustive()
    }
}

/// What one step produced.
struct StepOut {
    events: Vec<Event>,
    metrics: Vec<Metric>,
    status: StepStatus,
    output: Option<Value>,
}

struct CheckedExecution {
    diags: Vec<SeqDiag>,
    metrics: Vec<Metric>,
    backends: BTreeMap<String, String>,
    failed: bool,
    output: Option<Value>,
}

/// The settings of one run: the pool is built once from the global knobs.
struct RunCx {
    pool: rayon::ThreadPool,
    hermetic: bool,
}

/// The `run.*` settings of one step, read from the knobs the step sees.
#[derive(Clone, Copy)]
struct StepCx {
    seed: u64,
    budget: Option<u64>,
}

fn knob_error(name: &str, why: &str) -> Diagnostic {
    Diagnostic::new(sc_api::diag::API0003, format!("knob `{name}` {why}"))
}

fn int_knob(v: &KnobValues, name: &str) -> Result<i64, Diagnostic> {
    match v.get(name) {
        Some(KnobValue::Int(n)) => Ok(*n),
        _ => Err(knob_error(name, "is missing or not an integer")),
    }
}

impl RunCx {
    fn new(global: &KnobValues, hermetic: bool) -> Result<RunCx, Diagnostic> {
        let threads = usize::try_from(int_knob(global, "run.threads")?).map_err(|_| {
            Diagnostic::new(
                sc_kernel::codes::POOL,
                "knob `run.threads` does not fit the thread count",
            )
        })?;
        Ok(RunCx {
            pool: sc_kernel::pool(threads)?,
            hermetic,
        })
    }
}

impl StepCx {
    fn new(knobs: &KnobValues) -> Result<StepCx, Diagnostic> {
        let seed = u64::try_from(int_knob(knobs, "run.seed")?)
            .map_err(|_| knob_error("run.seed", "is negative"))?;
        let budget = u64::try_from(int_knob(knobs, "run.work_budget")?)
            .map_err(|_| knob_error("run.work_budget", "is negative"))?;
        Ok(StepCx {
            seed,
            budget: (budget > 0).then_some(budget),
        })
    }
}

/// Calls `finish` on every sink and returns the first error.
pub(crate) fn finish_all(sinks: &mut [Box<dyn Sink>]) -> Result<(), Diagnostic> {
    let mut first = Ok(());
    for s in sinks.iter_mut() {
        if let Err(e) = s.finish()
            && first.is_ok()
        {
            first = Err(e);
        }
    }
    first
}

fn facts_text(f: FactSet) -> String {
    let names: Vec<_> = f.iter().map(sc_api::fact::Fact::name).collect();
    if names.is_empty() {
        "none".to_owned()
    } else {
        names.join(", ")
    }
}

/// The facts the contracts derive after step `j`.
fn contract_of(p: &Prepared, flow: &Flow, j: usize) -> Result<FactSet, Diagnostic> {
    p.contracts.out.get(j).copied().flatten().ok_or_else(|| {
        Diagnostic::new(
            codes::CONTRACT_MISSING,
            format!(
                "the contracts hold no facts for step `{}`",
                flow.steps[j].path.as_str()
            ),
        )
    })
}

pub(crate) fn hash_of(
    p: &Prepared,
    flow: &Flow,
    j: usize,
) -> Result<sc_db::checkpoint::CheckpointHash, Diagnostic> {
    p.hashes.hashes.get(j).copied().flatten().ok_or_else(|| {
        Diagnostic::new(
            codes::HASH_MISSING,
            format!(
                "no checkpoint hash was computed for step `{}`",
                flow.steps[j].path.as_str()
            ),
        )
    })
}

/// Checks that the facts recorded in the resume input of input step `j` equal the facts the
/// flow derives for it.
///
/// # Errors
/// `APP0704` naming the input step and both fact sets.
pub(crate) fn check_resume_facts(
    p: &Prepared,
    flow: &Flow,
    j: usize,
    recorded: FactSet,
) -> Result<(), Diagnostic> {
    let want = contract_of(p, flow, j)?;
    if recorded == want {
        return Ok(());
    }
    let input = flow.steps[j].path.as_str();
    Err(Diagnostic::new(
        codes::FACT_RESUME,
        format!(
            "the input checkpoint of step `{input}` records the facts [{}], \
                 but the flow derives [{}]",
            facts_text(recorded),
            facts_text(want)
        ),
    )
    .with_step(Some(input.to_owned())))
}

/// Checks the run-scoped settings (`run.threads`) that `run_prepared` needs, so that a bad
/// value fails before a run directory exists.
///
/// # Errors
/// `KRN0005` for a bad `run.threads`.
pub(crate) fn check_run_settings(p: &Prepared) -> Result<(), Diagnostic> {
    RunCx::new(p.res.global(), false).map(drop)
}

fn run_command(
    reg: &Registry,
    ctx: &mut Ctx,
    id: &str,
    params: Value,
) -> Result<Value, Diagnostic> {
    let Some(cmd) = reg.command(id) else {
        return Err(Diagnostic::new(
            codes::STEP_COMMAND,
            format!("command `{id}` is not registered"),
        ));
    };
    let before = ctx.db.snapshot().design;
    let out = guard(|| cmd.run_json(ctx, params))?;
    // A command whose edits the clock tree record cannot follow, or that moves its sinks,
    // drops the trees; the note of the record names why (`CTR0101` to `CTR0103`).
    if let Some(note) = sc_ctree::newly_dropped(&before, &ctx.db.snapshot().design) {
        ctx.env.emit(note);
    }
    Ok(out)
}

fn run_hook(reg: &Registry, ctx: &mut Ctx, hook: &Hook) -> Result<(), Diagnostic> {
    match hook {
        Hook::Command { command, params } => {
            run_command(reg, ctx, command, Value::Object(params.clone())).map(drop)
        }
        Hook::Python { .. } => Err(Diagnostic::new(
            codes::PYTHON_FRONT_END,
            "the flow runner cannot run Python hooks",
        )),
    }
}

/// Runs the pre hooks, the command and the post hooks of a step. The first error stops it.
fn run_parts(reg: &Registry, ctx: &mut Ctx, step: &Step) -> Result<Value, Diagnostic> {
    for h in &step.pre {
        run_hook(reg, ctx, h)?;
    }
    let out = run_command(reg, ctx, &step.command, step.params.clone())?;
    for h in &step.post {
        run_hook(reg, ctx, h)?;
    }
    Ok(out)
}

/// Adds `d` after the diagnostics that belong to no task, which sort first.
fn push_late(diags: &mut Vec<SeqDiag>, mut d: Diagnostic, path: &str) {
    d.step = Some(path.to_owned());
    let at = diags.iter().take_while(|x| x.0.is_none()).count();
    // The policy can have dropped diagnostics, so the sequence numbers of the diagnostics
    // without a task have gaps: take the largest, not the count.
    let seq = diags[..at]
        .iter()
        .map(|x| x.1)
        .max()
        .map_or(0, |m| m.saturating_add(1));
    diags.insert(at, (None, seq, d));
}

fn out_of(
    step: &Step,
    diags: Vec<SeqDiag>,
    metrics: Vec<Metric>,
    backends: BTreeMap<String, String>,
    failed: bool,
    output: Option<Value>,
) -> StepOut {
    let path = step.path.as_str();
    let status = if failed {
        StepStatus::Failed
    } else if step.enabled {
        StepStatus::Ok
    } else {
        StepStatus::Disabled
    };
    let mut events = vec![Event {
        step: path.to_owned(),
        body: EventBody::StepBegin {
            command: step.command.clone(),
        },
    }];
    events.extend(diags.into_iter().map(|(task, seq, d)| Event {
        step: path.to_owned(),
        body: EventBody::Diagnostic {
            task,
            seq,
            diagnostic: Box::new(d),
        },
    }));
    events.push(Event {
        step: path.to_owned(),
        body: EventBody::StepEnd { status, backends },
    });
    let metrics = metrics
        .into_iter()
        .map(|m| Metric {
            step: path.to_owned(),
            ..m
        })
        .collect();
    StepOut {
        events,
        metrics,
        status,
        output,
    }
}

/// The state of the database that a query step must leave as it was.
struct Marker {
    source: sc_db::SnapshotSource,
    epoch: sc_db::Epoch,
    hwm: sc_db::HighWater,
    names: usize,
    generation: u32,
}

impl Marker {
    fn same_as(&self, other: &Marker) -> bool {
        self.source.same_db(&other.source)
            && self.epoch == other.epoch
            && self.hwm == other.hwm
            && self.names == other.names
            && self.generation == other.generation
    }
}

impl Session {
    pub(crate) fn attach_observations(&mut self, owner: crate::view::telemetry::TelemetryWriter) {
        self.observations = Some(owner);
        self.observe_authority();
    }

    fn observe_authority(&mut self) {
        if self.observations.is_none() {
            return;
        }
        let state = self.interactive_state();
        if let Some(observations) = &mut self.observations {
            observations.authority(
                state.key,
                crate::view::telemetry::readiness(state.readiness),
                crate::view::telemetry::publication(&state.publication),
            );
        }
    }

    fn observe_begin(&mut self, command: &str) {
        let id = self.reg.command(command).map(|command| command.meta().id);
        self.observe_authority();
        if let Some(observations) = &mut self.observations {
            observations.begin(id);
        }
    }

    fn observe_boundary(&mut self, diagnostic: &Diagnostic) {
        if let Some(observations) = &mut self.observations {
            observations.boundary(diagnostic);
        }
    }

    fn observe_finish(&mut self, status: StepStatus) {
        self.observe_authority();
        if let Some(observations) = &mut self.observations {
            observations.finish(match status {
                StepStatus::Ok => sc_view::observation::ObservedStepState::Ok,
                StepStatus::Failed => sc_view::observation::ObservedStepState::Failed,
                StepStatus::Disabled => sc_view::observation::ObservedStepState::Disabled,
            });
        }
    }

    /// A checked source import into a dedicated fresh service store.
    #[cfg(unix)]
    pub(crate) fn from_service_checkpoint(
        reg: Arc<Registry>,
        opts: &RunOptions,
        checkpoint: &Path,
        mut store: CheckpointStore,
        work_dir: Option<PathBuf>,
    ) -> Result<(Self, Vec<Diagnostic>), Diagnostic> {
        let (loaded, hash) = crate::store::load_service_input(
            checkpoint,
            &crate::store::tool_version(&opts.build, &opts.workers),
            opts.hermetic,
        )?;
        let path = crate::flow::StepPath::parse("session_input.initial")?;
        store.save(&path, hash, loaded.facts, &loaded.db)?;
        let session = Self {
            cancel: None,
            live: None,
            reg,
            ctx: Ctx::new(loaded.db),
            store: Box::new(store),
            build: opts.build.clone(),
            workers: Arc::new(opts.workers.clone()),
            scratch: work_dir.map_or(Scratch::Temp(None), Scratch::Dir),
            views: None,
            accepted: Some(interactive::AcceptedSeed {
                facts: loaded.facts,
                hash,
                origin: Some(StoredOrigin {
                    path: path.as_str().into(),
                    hash,
                }),
            }),
            interactive: None,
            recovery: interactive::RecoveryState::default(),
            failed_checkpoint: None,
            observations: None,
        };
        Ok((session, loaded.notes))
    }
    /// A session with an empty database and a store in a temporary folder.
    ///
    /// # Errors
    /// `IO0002` if the folder cannot be created.
    #[allow(
        clippy::needless_pass_by_value,
        reason = "the signature takes `BuildId` by value as the plan fixes"
    )]
    pub fn new(
        reg: Arc<Registry>,
        build: BuildId,
        workers: &Workers,
    ) -> Result<Session, Diagnostic> {
        Ok(Session {
            cancel: None,
            live: None,
            reg,
            ctx: Ctx::new(Db::new()),
            store: Box::new(CheckpointStore::temp(&build, workers)?),
            build,
            workers: Arc::new(workers.clone()),
            scratch: Scratch::Temp(None),
            views: None,
            accepted: Some(interactive::AcceptedSeed::empty()),
            interactive: None,
            recovery: interactive::RecoveryState::default(),
            failed_checkpoint: None,
            observations: None,
        })
    }

    /// The same session with `dir` as the folder for the scratch folders of the steps, in
    /// place of a temporary folder. `dir` is created when the first step needs it.
    #[must_use]
    pub fn with_work_dir(self, dir: PathBuf) -> Session {
        Session {
            scratch: Scratch::Dir(dir),
            ..self
        }
    }

    /// The same session whose running step can be cancelled through `cancel`.
    #[must_use]
    pub fn with_cancel(self, cancel: CancelHandle) -> Session {
        Session {
            cancel: Some(cancel),
            ..self
        }
    }

    /// Installs a store before a persistent Session lifetime starts.
    /// # Errors
    /// `APP1112` if persistent history or recovery owns the current store.
    pub fn replace_store(&mut self, store: Box<dyn StepStore>) -> Result<(), Diagnostic> {
        if self.interactive.is_some()
            || self.recovery.retained()
            || self.failed_checkpoint.is_some()
        {
            return Err(Diagnostic::new(
                codes::SESSION_STORE_LIFETIME,
                "store replacement is unavailable during a persistent Session lifetime",
            ));
        }
        if let Some(seed) = &mut self.accepted {
            seed.origin = None;
        }
        self.store = store;
        Ok(())
    }

    /// Attach a fresh metadata-enabled publisher and publish the current accepted database.
    /// # Errors
    /// Rejects reused, closed or metadata-free publishers, a second attachment or unavailable OS entropy.
    pub fn with_views(mut self, publisher: ViewPublisher) -> Result<Session, Diagnostic> {
        if self.views.is_some() {
            return Err(Diagnostic::new(
                codes::VIEW_PARAMS,
                "Session already owns a view publisher",
            ));
        }
        let policy = publisher
            .session_policy()
            .map_err(|e| Diagnostic::new(codes::VIEW_PARAMS, e.message))?;
        let mut bytes = [0; 16];
        getrandom::fill(&mut bytes)
            .map_err(|_| Diagnostic::new(codes::VIEW_UNAVAILABLE, "session entropy unavailable"))?;
        self.ctx
            .db
            .configure_view_accounting(policy.accounting_work());
        let mut views = SessionViews {
            publisher,
            session: SessionId(bytes),
            design: 1,
            source: self.ctx.db.source_identity(),
            policy,
            kind: PublicationKind::InputReset,
            status: SessionViewStatus::Ineligible,
        };
        views.publish(&self.ctx.db, PublicationKind::InputReset);
        self.views = Some(views);
        Ok(self)
    }

    /// The same session that sends the live events of its steps (step begin, phases and
    /// copies of metrics) to `l`. The record is not changed by it.
    #[must_use]
    pub fn with_live(self, l: Arc<dyn LiveListener>) -> Session {
        Session {
            live: Some(l),
            ..self
        }
    }

    #[must_use]
    pub fn view_session(&self) -> Option<SessionId> {
        self.views.as_ref().map(|views| views.session)
    }

    #[must_use]
    pub fn view_status(&self) -> SessionViewStatus {
        self.views
            .as_ref()
            .map_or(SessionViewStatus::Detached, |views| views.status.clone())
    }

    /// Retry only the current eligible accepted state, without execution or a new identity.
    pub fn retry_views(&mut self) -> SessionViewStatus {
        if let Some(views) = &mut self.views
            && matches!(views.status, SessionViewStatus::Publication(_))
        {
            views.publish(&self.ctx.db, views.kind);
        }
        self.view_status()
    }

    /// End publication without waiting for the reclamation worker. Drop is the fallback.
    pub fn end_views(&mut self) {
        if let Some(views) = &mut self.views {
            views.publisher.finish();
            views.status = SessionViewStatus::Ended;
        }
        self.observe_authority();
        if let Some(observations) = &mut self.observations {
            observations.end();
        }
    }

    /// The database after the last run.
    ///
    /// - After a step that ran to the end: its output.
    /// - After a step that failed in its command, its policy or its save: the input of
    ///   that step, loaded again from the store (an empty database for a root step).
    /// - After a step whose input could not be loaded, or whose loaded input records other
    ///   facts (`APP0703`): the database as it was before that step, which is the output
    ///   of the previous step that ran.
    /// - If loading the input again after a failure fails too: what the failed step left,
    ///   which can hold changes it committed before it failed.
    ///
    /// Before any run it is empty.
    #[must_use]
    pub fn db(&self) -> &Db {
        &self.ctx.db
    }

    /// Like [`Session::run_in`] for a flow the caller has checked already (`p` is
    /// `prepare(.., flow, opts)`), so the input files are read once, for `config.lock`
    /// ([`crate::run::rewrite_config_lock`]) and for the run.
    ///
    /// # Errors
    /// The errors of [`Session::run_prepared`], except the errors of `finish`, and those of
    /// loading the input of the first step.
    pub fn run_in_prepared(
        &mut self,
        run: &mut OpenRun,
        flow: &Flow,
        p: &Prepared,
        opts: &RunOptions,
    ) -> Result<RunReport, Diagnostic> {
        let start = run.start.take();
        self.run_loaded(flow, p, opts, start, &mut run.sinks)
    }

    /// Checks the flow, loads the input of the first selected step once and runs the steps.
    ///
    /// Every sink gets `finish` on every return path.
    ///
    /// # Errors
    /// The errors of [`prepare`]; the load errors of [`StepStore::load`] for the input of
    /// the first step; and the errors of [`Session::run_prepared`], which include `APP0704`
    /// if that input records other facts than the flow derives. A failing step is no error:
    /// it shows in the report.
    pub fn run_flow(
        &mut self,
        flow: &Flow,
        opts: &RunOptions,
        sinks: &mut [Box<dyn Sink>],
    ) -> Result<RunReport, Diagnostic> {
        let checked = (|| {
            let p = prepare(&self.reg, flow, opts)?;
            let start = match p.steps.first().and_then(|&i| flow.steps[i].input) {
                Some(j) => Some(
                    self.store
                        .load(&flow.steps[j].path, hash_of(&p, flow, j)?)?,
                ),
                None => None,
            };
            Ok::<_, Diagnostic>((p, start))
        })();
        match checked {
            Ok((p, start)) => self.run_prepared(flow, &p, opts, start, sinks),
            Err(error) => {
                let _ = finish_all(sinks);
                Err(error)
            }
        }
    }

    /// Starts a run that keeps `sinks` open across calls of [`Session::run_in`].
    #[must_use]
    #[allow(
        clippy::unused_self,
        reason = "the run belongs to this session; the signature is fixed by the plan"
    )]
    pub fn open_run(&mut self, sinks: Vec<Box<dyn Sink>>) -> OpenRun {
        OpenRun::new(sinks, None, None)
    }

    /// Like [`Session::run_flow`], into the sinks of `run`, which are not finished. Steps
    /// that ran in an earlier call are in the step store, so `flow` may continue them. The
    /// flow is always checked with `opts` (selection, knobs, hashes); to run a flow that is
    /// checked already use [`Session::run_in_prepared`].
    ///
    /// # Errors
    /// The errors of [`Session::run_flow`], except the errors of `finish`.
    pub fn run_in(
        &mut self,
        run: &mut OpenRun,
        flow: &Flow,
        opts: &RunOptions,
    ) -> Result<RunReport, Diagnostic> {
        let start = run.start.take();
        self.run_checked(flow, opts, start, &mut run.sinks)
    }

    /// Checks the flow, loads the input of the first selected step (unless `start` holds it)
    /// and runs the steps. Does not finish the sinks.
    fn run_checked(
        &mut self,
        flow: &Flow,
        opts: &RunOptions,
        start: Option<Loaded>,
        sinks: &mut [Box<dyn Sink>],
    ) -> Result<RunReport, Diagnostic> {
        let p = prepare(&self.reg, flow, opts)?;
        self.run_loaded(flow, &p, opts, start, sinks)
    }

    /// Loads the input of the first selected step (unless `start` holds it) and runs the
    /// steps of the checked flow. Does not finish the sinks.
    fn run_loaded(
        &mut self,
        flow: &Flow,
        p: &Prepared,
        opts: &RunOptions,
        mut start: Option<Loaded>,
        sinks: &mut [Box<dyn Sink>],
    ) -> Result<RunReport, Diagnostic> {
        if start.is_none()
            && let Some(&first) = p.steps.first()
            && let Some(j) = flow.steps[first].input
        {
            start = Some(self.store.load(&flow.steps[j].path, hash_of(p, flow, j)?)?);
        }
        let mut final_status = None;
        let result = self.run_steps(flow, p, opts, start, sinks, &mut final_status);
        if let Some(status) = final_status {
            self.observe_finish(status);
        }
        result
    }

    /// Runs the selected steps of a checked flow.
    ///
    /// `start` is the input of the first selected step, if it has one. Every sink gets
    /// `finish`, also when a step fails or a sink fails.
    ///
    /// # Errors
    /// `APP0704` if `start` records other facts than the flow derives, `APP0706` if `start`
    /// is given for a first step without an input, `KRN0005` for a bad `run.threads`, and
    /// the first error of a sink. A
    /// failing step is no error: it stops the flow and shows in the report.
    pub fn run_prepared(
        &mut self,
        flow: &Flow,
        p: &Prepared,
        opts: &RunOptions,
        start: Option<Loaded>,
        sinks: &mut [Box<dyn Sink>],
    ) -> Result<RunReport, Diagnostic> {
        let mut observation_final = None;
        let run = self.run_steps(flow, p, opts, start, sinks, &mut observation_final);
        let finished = finish_all(sinks);
        if let Some(status) = observation_final {
            if let Err(d) = &finished {
                self.observe_boundary(d);
            }
            self.observe_finish(status);
        }
        let report = run?;
        finished.map(|()| report)
    }

    fn run_steps(
        &mut self,
        flow: &Flow,
        p: &Prepared,
        opts: &RunOptions,
        mut start: Option<Loaded>,
        sinks: &mut [Box<dyn Sink>],
        observation_final: &mut Option<StepStatus>,
    ) -> Result<RunReport, Diagnostic> {
        if let Some(l) = &start
            && let Some(&first) = p.steps.first()
        {
            let step = &flow.steps[first];
            let Some(j) = step.input else {
                return Err(Diagnostic::new(
                    codes::START_ROOT,
                    format!(
                        "a start input was given, but step `{}` has no input step",
                        step.path.as_str()
                    ),
                )
                .with_step(Some(step.path.as_str().to_owned())));
            };
            check_resume_facts(p, flow, j, l.facts)?;
        }
        let cx = RunCx::new(p.res.global(), opts.hermetic)?;
        let mut report = RunReport {
            steps: Vec::new(),
            outputs: Vec::new(),
            ok: true,
        };
        let mut last = None;
        for (k, &i) in p.steps.iter().enumerate() {
            let live = self.live_for(flow, i);
            live.step_begin(&flow.steps[i].command);
            let out = self.run_step(
                &cx,
                flow,
                p,
                k,
                i,
                (k == 0).then_some(&mut start),
                last,
                &live,
            );
            *observation_final = Some(out.status);
            // Every sink gets the batch; the first error is returned afterwards, so a failing
            // file sink does not hide the lines of the step from the others.
            let mut first = Ok(());
            for s in sinks.iter_mut() {
                for r in [s.events(&out.events), s.metrics(&out.metrics)] {
                    if let Err(e) = r
                        && first.is_ok()
                    {
                        first = Err(e);
                    }
                }
            }
            if let Err(d) = first {
                self.observe_boundary(&d);
                return Err(d);
            }
            if k + 1 < p.steps.len() && out.status != StepStatus::Failed {
                self.observe_finish(out.status);
                *observation_final = None;
            }
            let path = flow.steps[i].path.as_str().to_owned();
            report.steps.push((path.clone(), out.status));
            if let Some(v) = out.output {
                report.outputs.push((path, v));
            }
            if out.status == StepStatus::Failed {
                report.ok = false;
                break;
            }
            last = Some(i);
        }
        Ok(report)
    }

    /// The live handle of step `i`: it forwards to the listener of the session. Without one
    /// it still holds the phase list, so a debug build catches an unlisted phase.
    fn live_for(&self, flow: &Flow, i: usize) -> Live {
        let step = &flow.steps[i];
        let phases = self
            .reg
            .command(&step.command)
            .map_or((&[][..], &[][..], &[][..]), |c| {
                let m = c.meta();
                (m.phases, m.optional_phases, m.progress)
            });
        let (phases, optional, units) = phases;
        let path = step.path.as_str().to_owned();
        match &self.live {
            Some(l) => Live::new(Arc::clone(l), path, phases)
                .with_optional(optional)
                .with_units(units),
            None => Live::unlistened(path, phases)
                .with_optional(optional)
                .with_units(units),
        }
    }

    /// An empty folder for the worker jobs of the step at `path`: `<root>/<path>`. A step path
    /// has only dot-separated names, so it is a valid folder name. A folder left by an earlier
    /// run is removed first, since a worker job directory that exists is an error.
    fn step_scratch(&mut self, path: &str) -> Result<PathBuf, Diagnostic> {
        let dir = self.scratch.root()?.join(path);
        // The message names the folder relative to the root, so no absolute path reaches
        // the events.
        let fail = |what: &str, e: &std::io::Error| {
            Diagnostic::new(
                sc_io::IO0002,
                format!("cannot {what} the scratch folder `{path}`: {e}"),
            )
        };
        match std::fs::remove_dir_all(&dir) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(fail("remove", &e)),
        }
        std::fs::create_dir_all(&dir).map_err(|e| fail("create", &e))?;
        Ok(dir)
    }

    /// Puts the input of step `i` into the database and returns its facts and load notes.
    fn acquire(
        &mut self,
        flow: &Flow,
        p: &Prepared,
        i: usize,
        start: Option<&mut Option<Loaded>>,
        last: Option<usize>,
    ) -> Result<(FactSet, Vec<Diagnostic>), Diagnostic> {
        let Some(j) = flow.steps[i].input else {
            self.reset_recovery_input();
            self.ctx.db = Db::new();
            self.accepted = Some(interactive::AcceptedSeed::empty());
            return Ok((FactSet::new(), Vec::new()));
        };
        let want = contract_of(p, flow, j)?;
        let given = start.and_then(Option::take);
        if given.is_none() && last == Some(j) {
            return Ok((want, Vec::new()));
        }
        let input = &flow.steps[j].path;
        let loaded = match given {
            Some(l) => l,
            None => self.store.load(input, hash_of(p, flow, j)?)?,
        };
        if loaded.facts != want {
            return Err(Diagnostic::new(
                codes::FACT_RECORDED,
                format!(
                    "the stored input `{}` of step `{}` records the facts [{}], but the \
                     contracts derive [{}]",
                    input.as_str(),
                    flow.steps[i].path.as_str(),
                    facts_text(loaded.facts),
                    facts_text(want)
                ),
            ));
        }
        self.reset_recovery_input();
        self.ctx.db = loaded.db;
        self.accepted = Some(interactive::AcceptedSeed {
            facts: loaded.facts,
            hash: hash_of(p, flow, j)?,
            origin: Some(StoredOrigin {
                path: input.as_str().into(),
                hash: hash_of(p, flow, j)?,
            }),
        });
        Ok((loaded.facts, loaded.notes))
    }

    /// Runs the command of a step in the pool of the run.
    fn exec(&mut self, cx: &RunCx, step: &Step) -> Result<Value, Diagnostic> {
        let reg = Arc::clone(&self.reg);
        let ctx = &mut self.ctx;
        let span = tracing::info_span!("step", path = step.path.as_str());
        cx.pool
            .install(|| span.in_scope(|| run_parts(&reg, ctx, step)))
    }

    /// What a query step must leave unchanged: the database itself (a command can swap
    /// `ctx.db`), the epoch, the high-water marks and the number of names (a dropped
    /// transaction still adds names).
    fn marker(&self) -> Marker {
        Marker {
            source: self.ctx.db.source(),
            epoch: self.ctx.db.command_revision().1,
            hwm: self.ctx.db.high_water(),
            names: self.ctx.db.name_count(),
            generation: self.ctx.db.command_revision().0,
        }
    }

    /// Records the facts of a step and saves its output. A step that passes its input
    /// through (`pass`) is recorded as an alias of its input if the store can.
    fn save(
        &mut self,
        flow: &Flow,
        p: &Prepared,
        i: usize,
        in_facts: FactSet,
        pass: bool,
        origin: Option<&StoredOrigin>,
    ) -> Result<(), Diagnostic> {
        let step = &flow.steps[i];
        let facts = if step.enabled {
            contract::apply(&self.reg, step, in_facts)?
        } else {
            in_facts
        };
        if facts != contract_of(p, flow, i)? {
            return Err(Diagnostic::new(
                codes::FACT_RECORDED,
                format!(
                    "step `{}` ended with the facts [{}], but the contracts derive [{}]",
                    step.path.as_str(),
                    facts_text(facts),
                    facts_text(contract_of(p, flow, i)?)
                ),
            ));
        }
        if pass
            && let Some(origin) = origin
            && self.store.alias(
                &step.path,
                hash_of(p, flow, i)?,
                &crate::flow::StepPath::parse(&origin.path)?,
                origin.hash,
            )?
        {
            self.record_saved_seed(step, hash_of(p, flow, i)?, facts);
            return Ok(());
        }
        if pass
            && let Some(j) = step.input
            && self.store.alias(
                &step.path,
                hash_of(p, flow, i)?,
                &flow.steps[j].path,
                hash_of(p, flow, j)?,
            )?
        {
            self.record_saved_seed(step, hash_of(p, flow, i)?, facts);
            return Ok(());
        }
        self.store
            .save(&step.path, hash_of(p, flow, i)?, facts, &self.ctx.db)?;
        self.record_saved_seed(step, hash_of(p, flow, i)?, facts);
        Ok(())
    }

    fn record_saved_seed(
        &mut self,
        step: &Step,
        hash: sc_db::checkpoint::CheckpointHash,
        facts: FactSet,
    ) {
        self.accepted = Some(interactive::AcceptedSeed {
            facts,
            hash,
            origin: Some(StoredOrigin {
                path: step.path.as_str().into(),
                hash,
            }),
        });
    }

    /// Puts the input of step `i` back into the database. A command may have committed
    /// before it failed, and a dropped transaction still uses up names and IDs.
    fn restore(&mut self, flow: &Flow, p: &Prepared, i: usize) -> Result<(), Diagnostic> {
        match flow.steps[i].input {
            None => {
                self.ctx.db = Db::new();
                self.accepted = Some(interactive::AcceptedSeed::empty());
            }
            Some(j) => {
                let loaded = self.store.load(&flow.steps[j].path, hash_of(p, flow, j)?)?;
                self.accepted = Some(interactive::AcceptedSeed {
                    facts: loaded.facts,
                    hash: hash_of(p, flow, j)?,
                    origin: Some(StoredOrigin {
                        path: flow.steps[j].path.as_str().into(),
                        hash: hash_of(p, flow, j)?,
                    }),
                });
                self.ctx.db = loaded.db;
            }
        }
        self.reset_recovery_input();
        if let Some(views) = &mut self.views {
            views.source_changed(&mut self.ctx.db);
            views.publish(&self.ctx.db, PublicationKind::Restored);
        }
        Ok(())
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "the state of one step of the loop"
    )]
    fn run_step(
        &mut self,
        cx: &RunCx,
        flow: &Flow,
        p: &Prepared,
        k: usize,
        i: usize,
        start: Option<&mut Option<Loaded>>,
        last: Option<usize>,
        live: &Live,
    ) -> StepOut {
        let step = &flow.steps[i];
        let path = step.path.as_str();
        let knobs = p.res.for_step(&self.reg, flow, i);
        self.observe_begin(&step.command);
        let scx = match StepCx::new(&knobs) {
            Ok(x) => x,
            Err(d) => {
                let mut diags = Vec::new();
                self.observe_boundary(&d);
                push_late(&mut diags, d, path);
                return out_of(step, diags, Vec::new(), BTreeMap::new(), true, None);
            }
        };
        let scratch_dir = match self.step_scratch(path) {
            Ok(x) => x,
            Err(d) => {
                let mut diags = Vec::new();
                self.observe_boundary(&d);
                push_late(&mut diags, d, path);
                return out_of(step, diags, Vec::new(), BTreeMap::new(), true, None);
            }
        };
        let (in_facts, notes) = match self.acquire(flow, p, i, start, last) {
            Ok(x) => x,
            Err(d) => {
                let mut diags = Vec::new();
                self.observe_boundary(&d);
                push_late(&mut diags, d, path);
                return out_of(step, diags, Vec::new(), BTreeMap::new(), true, None);
            }
        };
        self.ctx.db.start_step();
        if let Some(views) = &mut self.views {
            views.source_changed(&mut self.ctx.db);
            views.publish(&self.ctx.db, PublicationKind::InputReset);
        }
        let mut result = self.checked_execution(
            cx,
            flow,
            p,
            k,
            i,
            in_facts,
            notes,
            knobs,
            scx,
            &scratch_dir,
            None,
            ExecutionAccess::ReadWrite,
            live,
        );
        if result.failed {
            if let Err(d) = self.restore(flow, p, i) {
                self.accepted = None;
                self.observe_boundary(&d);
                push_late(&mut result.diags, d, path);
                if let Some(views) = &mut self.views {
                    views.invalidate();
                }
            }
            result.output = None;
        } else {
            if let Some(views) = &mut self.views {
                views.publish(&self.ctx.db, PublicationKind::Accepted);
            }
            let _ = std::fs::remove_dir_all(&scratch_dir);
        }
        out_of(
            step,
            result.diags,
            result.metrics,
            result.backends,
            result.failed,
            result.output,
        )
    }

    #[allow(
        clippy::too_many_arguments,
        clippy::too_many_lines,
        reason = "shared checked step body, with boundary owned by the caller"
    )]
    fn checked_execution(
        &mut self,
        cx: &RunCx,
        flow: &Flow,
        p: &Prepared,
        k: usize,
        i: usize,
        in_facts: FactSet,
        notes: Vec<Diagnostic>,
        knobs: KnobValues,
        scx: StepCx,
        scratch_dir: &Path,
        origin: Option<&StoredOrigin>,
        access: ExecutionAccess,
        live: &Live,
    ) -> CheckedExecution {
        let step = &flow.steps[i];
        let path = step.path.as_str();
        let before = (step.enabled && contract::is_query(&self.reg, step)).then(|| self.marker());
        self.observe_authority();
        let readonly_before = (access == ExecutionAccess::DesignReadOnly).then(|| self.marker());
        let job = Job::new(scx.budget);
        if let Some(c) = &self.cancel {
            c.attach(&job, path);
        }
        if let Some(observations) = &mut self.observations {
            observations.attach_root(&job);
        }
        let observations = self
            .observations
            .as_mut()
            .and_then(crate::view::telemetry::TelemetryWriter::take_relay);
        self.ctx.env = Env {
            job,
            knobs,
            step: path.to_owned(),
            seed: scx.seed,
            hermetic: cx.hermetic,
            workers: Some(Arc::clone(&self.workers) as Arc<dyn Any + Send + Sync>),
            scratch: Some(scratch_dir.to_path_buf()),
            observations,
            ..Env::default()
        };
        self.ctx.env.live = live.clone();
        self.ctx.env.events.set_live(live.clone());
        for n in notes {
            self.ctx.env.emit(n);
        }
        let mut output = None;
        let mut failed = false;
        if step.enabled {
            match self.exec(cx, step) {
                Ok(v) => output = Some(v),
                Err(d) => {
                    self.ctx.env.emit(d);
                    failed = true;
                }
            }
        }
        if !failed && readonly_before.is_some_and(|marker| !marker.same_as(&self.marker())) {
            self.ctx.env.emit(Diagnostic::new(
                codes::QUERY_CHANGED_READ_ONLY,
                "command changed the design across a read-only execution boundary",
            ));
            failed = true;
            output = None;
        }
        if let Some(views) = &mut self.views {
            views.source_changed(&mut self.ctx.db);
        }
        let (diags, metrics) = self.ctx.env.events.take_sorted();
        if let Some(observations) = &mut self.observations {
            observations.restore_relay(self.ctx.env.observations.take());
        }
        let backends = std::mem::take(&mut self.ctx.env.backends);
        let mut diags: Vec<SeqDiag> = diags
            .into_iter()
            .filter_map(|(task, seq, d)| {
                let mut code = [0u8; 8];
                let len = d.code().as_str().len();
                let declared = d.severity();
                if len <= code.len() {
                    code[..len].copy_from_slice(d.code().as_str().as_bytes());
                }
                let final_diagnostic = p.policies[k].apply(d);
                if len <= code.len()
                    && let Some(observations) = &mut self.observations
                {
                    observations.final_diagnostic(
                        sc_api::event::DiagnosticToken { task, seq },
                        std::str::from_utf8(&code[..len]).unwrap_or(""),
                        declared,
                        final_diagnostic.as_ref().map(Diagnostic::severity),
                    );
                }
                final_diagnostic.map(|d| (task, seq, d))
            })
            .map(|(task, seq, d)| {
                let epoch = d.epoch.and_then(|e| self.ctx.db.step_epoch(e));
                let d = d.with_step(Some(path.to_owned())).with_epoch(epoch);
                (task, seq, d)
            })
            .collect();
        failed |= diags.iter().any(|x| x.2.severity() == Severity::Error);
        let pass = before.is_some_and(|b| b.same_as(&self.marker()));
        if !failed && let Err(d) = self.save(flow, p, i, in_facts, pass, origin) {
            self.observe_boundary(&d);
            push_late(&mut diags, d, path);
            failed = true;
        }
        CheckedExecution {
            diags,
            metrics,
            backends,
            failed,
            output,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn diag(msg: &str) -> Diagnostic {
        Diagnostic::new(sc_api::diag::API0001, msg)
    }

    #[test]
    fn cancel_handle_cancels_the_running_and_the_next_job() {
        let c = CancelHandle::default();
        let running = Job::new(None);
        c.attach(&running, "a");
        assert!(!running.is_cancelled());
        c.request();
        assert!(running.is_cancelled());
        // A request that arrives between two steps cancels the next one at once.
        let next = Job::new(None);
        c.attach(&next, "b");
        assert!(next.is_cancelled());
        // After clear, a new job is not cancelled and the old one is forgotten.
        c.clear();
        let later = Job::new(None);
        c.attach(&later, "c");
        assert!(!later.is_cancelled());
    }

    #[test]
    fn push_late_continues_after_the_largest_seq() {
        // The diagnostics with seq 0 and 1 were dropped by the policy.
        let mut diags: Vec<SeqDiag> = vec![
            (None, 2, diag("a")),
            (None, 5, diag("b")),
            (Some(sc_api::event::TaskKey(0)), 0, diag("c")),
        ];
        push_late(&mut diags, diag("late"), "s");
        assert_eq!(diags.len(), 4);
        assert_eq!(diags[2].0, None);
        assert_eq!(diags[2].1, 6);
        assert_eq!(diags[2].2.step.as_deref(), Some("s"));
        assert!(diags[3].0.is_some());
        let mut none: Vec<SeqDiag> = Vec::new();
        push_late(&mut none, diag("only"), "s");
        assert_eq!(none[0].1, 0);
    }
}
