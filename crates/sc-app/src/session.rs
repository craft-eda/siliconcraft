//! Sessions and the flow runner.
//!
//! A [`Session`] owns the command context and the step store. [`Session::run_prepared`] runs
//! the selected steps of a checked flow one after the other and sends their events and metrics
//! to the sinks.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::stream::{RunHandle, RunLayer, StreamListener, next_run_id};
use craft_api::diag::{Diagnostic, Severity};
use craft_api::event::{Event, EventBody, Metric, SeqDiag, StepStatus};
use craft_api::fact::FactSet;
use craft_api::knob::{KnobValue, KnobValues};
use craft_api::live::Live;
use craft_db::Db;
use craft_kernel::job::Progress;
use craft_kernel::{Ctx, Env, Job, guard};
use serde_json::Value;

use crate::codes;
use crate::contract;
use crate::flow::{Flow, Hook, Step};
use crate::prepare::{Prepared, RunOptions, prepare};
use crate::registry::Registry;
use crate::sink::{Sink, io_error};
use crate::store::{CheckpointStore, Loaded, StepStore};
use craft_cmd_base::BuildId;
use craft_worker::Workers;

mod interactive;
mod interactive_actions;
mod interactive_history;
#[cfg(test)]
mod pipeline_tests;
mod script;
pub use interactive::{
    InteractiveAdmissionError, InteractiveDisposition, InteractiveReadiness, InteractiveRecovery,
    InteractiveResult, InteractiveState,
};
pub(crate) use script::ScriptCx;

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

/// What a run did.
#[derive(Debug, Clone, PartialEq)]
pub struct RunReport {
    /// The steps that started, with how each ended, in run order.
    pub steps: Vec<(String, StepStatus)>,
    /// The output of each step command that ran to the end, by step path.
    pub outputs: Vec<(String, Value)>,
    /// True if every step that started ended `Ok` or `Disabled` and the run was not cancelled.
    pub ok: bool,
    /// True if the run ended after a step that ended well while a cancel was asked for: that
    /// step is stored and no later step ran. `ok` is false then.
    pub cancelled: bool,
}

impl RunReport {
    /// The report of a run that has started no step yet.
    #[must_use]
    pub fn started() -> RunReport {
        RunReport {
            steps: Vec::new(),
            outputs: Vec::new(),
            ok: true,
            cancelled: false,
        }
    }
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
    /// The run of the stream of this session: its listeners and the rows of the open step.
    stream: RunHandle,
    reg: Arc<Registry>,
    ctx: Ctx,
    store: Box<dyn StepStore>,
    workers: Arc<Workers>,
    scratch: Scratch,
    /// Counts the databases the Session has held; a key of an earlier one is stale.
    design: u64,
    source: craft_db::DbSourceIdentity,
    accepted: Option<interactive::AcceptedSeed>,
    interactive: Option<SessionHistory>,
    recovery: interactive::RecoveryState,
    failed_checkpoint: Option<craft_db::CommandCheckpoint>,
    /// `APP0423` was raised: the stream did not see a step of this session.
    stream_unseen: bool,
    /// Which analyses stay at the end of the step that runs.
    keep: Keep,
    /// What the analyses of the coming step were charged before it started (the sync of a kept
    /// value, before the change log restarts), for the meter of that step.
    pre_work: Vec<(&'static str, u64)>,
    /// The notes of that sync (a value dropped because its sync failed), emitted by the step.
    pre_notes: Vec<Diagnostic>,
}

/// Which analysis values stay after the step that runs: all of them (an interactive session or
/// a script, where the next command is not known; one value per analysis type), or those the
/// next step of the flow names (`CommandMeta::analyses`).
#[derive(Clone, Copy, Debug)]
enum Keep {
    All,
    Declared(&'static [&'static str]),
}

impl Keep {
    fn names(self, analysis: &str) -> bool {
        match self {
            Keep::All => true,
            Keep::Declared(names) => names.contains(&analysis),
        }
    }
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
    Diagnostic::new(craft_api::diag::API0003, format!("knob `{name}` {why}"))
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
                craft_kernel::codes::POOL,
                "knob `run.threads` does not fit the thread count",
            )
        })?;
        let pool = craft_kernel::pool(threads)?;
        crate::phases::note_threads(pool.install(craft_kernel::threads));
        Ok(RunCx { pool, hermetic })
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
    let names: Vec<_> = f.iter().map(craft_api::fact::Fact::name).collect();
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
) -> Result<craft_db::checkpoint::CheckpointHash, Diagnostic> {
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

/// Refuses a mutation that changes cells or nets when the design has a power intent record that
/// the mutation cannot keep valid. A query and a mutation with `keeps_power_intent` pass. This is
/// the one check of the runner: the flow runner, the interactive session and the script front
/// ends all run a command through `run_command`, and the viewer server runs queries only.
///
/// # Errors
/// `PWI0014`, before the command runs.
pub fn guard_command(
    meta: &craft_api::command::CommandMeta,
    design: &craft_db::Design,
) -> Result<(), Diagnostic> {
    if meta.kind != craft_api::command::CommandKind::Mutation || meta.keeps_power_intent {
        return Ok(());
    }
    sc_power_intent::guard(design, meta.id)
}

/// Creates the missing parent folders of every output file that `params` name by the declared
/// outputs of `meta`, so no writer fails on a missing folder. This is the one place: every
/// command of a flow step, a hook, an interactive line or a script call runs through
/// `run_command`.
///
/// # Errors
/// `APP0506` for a folder that cannot be created, before the command runs.
fn make_output_folders(
    meta: &craft_api::command::CommandMeta,
    params: &Value,
) -> Result<(), Diagnostic> {
    for spec in meta.outputs {
        let Some((paths, _)) = crate::param_path::values(params.as_object(), spec) else {
            continue;
        };
        for p in paths {
            let Some(folder) = Path::new(p).parent().filter(|f| !f.as_os_str().is_empty()) else {
                continue;
            };
            if folder.is_dir() {
                continue;
            }
            std::fs::create_dir_all(folder).map_err(|e| {
                Diagnostic::new(
                    codes::OUTPUT_FOLDER,
                    format!("cannot create the folder of the output file `{p}`: {e}"),
                )
            })?;
        }
    }
    Ok(())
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
    // `synthesize` keeps the power intent for the stages of its window, as the stage metas say.
    let meta = reg.meta_for(id, &params).unwrap_or_else(|| cmd.meta());
    guard_command(&meta, &before)?;
    make_output_folders(&meta, &params)?;
    install_table_source(ctx)?;
    let out = guard(|| cmd.run_json(ctx, params))?;
    // A command whose edits the clock tree record cannot follow, or that moves its sinks,
    // drops the trees; the note of the record names why (`CTR0101` to `CTR0103`).
    if let Some(note) = sc_ctree::newly_dropped(&before, &ctx.db.snapshot().design) {
        ctx.env.emit(note);
    }
    Ok(out)
}

/// Gives the job of the command the source of the wire tables when `timing.wire = table`, else
/// takes it away: the timers the command builds read it where they take the knobs
/// (`sc_timing::table_source`). One source for the command, so the table is made once per epoch.
fn install_table_source(ctx: &mut Ctx) -> Result<(), Diagnostic> {
    let table = matches!(
        ctx.env.knobs.get("timing.wire"),
        Some(craft_api::knob::KnobValue::Str(w)) if w == "table"
    );
    let source = if table {
        let tables = crate::route::wire_table::AppTables::new(&ctx.env.knobs)?;
        Some(Arc::new(sc_timing::TableSources(Arc::new(tables)))
            as Arc<dyn std::any::Any + Send + Sync>)
    } else {
        None
    };
    ctx.env.job.set_source(source);
    Ok(())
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
    // The pipeline is the step's own: its hooks run their commands with the default passes.
    let plan = ctx.env.pipeline.take();
    for h in &step.pre {
        run_hook(reg, ctx, h)?;
    }
    ctx.env.pipeline = plan;
    let out = run_command(reg, ctx, &step.command, step.params.clone());
    ctx.env.pipeline = None;
    let out = out?;
    if let Some((pass, knob)) = ctx.env.unread_option() {
        return Err(Diagnostic::new(
            codes::PIPELINE_OPTION_UNREAD,
            format!(
                "step `{}`: the option of pass `{pass}` that sets knob `{knob}` was not read by the pass",
                step.path.as_str()
            ),
        ));
    }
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
            pipeline: crate::config::non_default_pipeline(step),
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
    source: craft_db::SnapshotSource,
    epoch: craft_db::Epoch,
    hwm: craft_db::HighWater,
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

/// The state a command is issued against: which database, which generation and epoch of it.
/// A command issued against another state is refused as stale.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StateKey {
    pub design: u64,
    pub generation: u32,
    pub epoch: u64,
}

/// The state of the undo and redo actions: the state key and the history revision.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ActionKey {
    pub state: StateKey,
    pub revision: u64,
}

impl Session {
    /// Counts a new design when the database is not the one held before.
    fn source_changed(&mut self) {
        let source = self.ctx.db.source_identity();
        if !self.source.same_db(&source) {
            self.design = self.design.saturating_add(1);
            self.source = source;
        }
    }

    /// A checked source import into a dedicated fresh service store.
    ///
    /// # Errors
    /// The diagnostics of the checkpoint reader and the store.
    #[cfg(unix)]
    pub fn from_service_checkpoint(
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
        let ctx = Ctx::new(loaded.db);
        let source = ctx.db.source_identity();
        let session = Self {
            cancel: None,
            stream: RunLayer::register(next_run_id(), Vec::new()),
            reg,
            ctx,
            design: 1,
            source,
            store: Box::new(store),
            build: opts.build.clone(),
            workers: Arc::new(opts.workers.clone()),
            scratch: work_dir.map_or(Scratch::Temp(None), Scratch::Dir),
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
            stream_unseen: false,
            keep: Keep::All,
            pre_work: Vec::new(),
            pre_notes: Vec::new(),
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
        let ctx = Ctx::new(Db::new());
        let source = ctx.db.source_identity();
        Ok(Session {
            cancel: None,
            stream: RunLayer::register(next_run_id(), Vec::new()),
            reg,
            ctx,
            design: 1,
            source,
            store: Box::new(CheckpointStore::temp(&build, workers)?),
            build,
            workers: Arc::new(workers.clone()),
            scratch: Scratch::Temp(None),
            accepted: Some(interactive::AcceptedSeed::empty()),
            interactive: None,
            recovery: interactive::RecoveryState::default(),
            failed_checkpoint: None,
            stream_unseen: false,
            keep: Keep::All,
            pre_work: Vec::new(),
            pre_notes: Vec::new(),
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

    /// The same session that also sends the stream of its steps (step begin and end, phases,
    /// units, progress, rows and copies of metrics) to `l`, after the listeners it has. The
    /// record is not changed by it.
    #[must_use]
    pub fn with_live(self, l: Arc<dyn StreamListener>) -> Session {
        self.stream.listen(l);
        self
    }

    /// The number of rows, stops and details of the steps so far that did not fit their kind
    /// and were dropped.
    #[must_use]
    pub fn bad_events(&self) -> u64 {
        self.stream.bad_events()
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
        self.run_steps(flow, p, opts, start, sinks)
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
        let run = self.run_steps(flow, p, opts, start, sinks);
        let finished = finish_all(sinks);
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
        let mut report = RunReport::started();
        let mut last = None;
        for (k, &i) in p.steps.iter().enumerate() {
            let live = self.live_for(flow, i);
            let mut out = self.run_step(
                &cx,
                flow,
                p,
                k,
                i,
                (k == 0).then_some(&mut start),
                last,
                &live,
            );
            self.add_rows(&mut out.events, flow.steps[i].path.as_str());
            // Every sink gets the batch; the first error is returned afterwards, so a failing
            // file sink does not hide the lines of the step from the others.
            let mut first = Ok(());
            crate::sink::offer_rtl(&self.ctx.db, &out.events, sinks);
            for s in sinks.iter_mut() {
                for r in [s.events(&out.events), s.metrics(&out.metrics)] {
                    if let Err(e) = r
                        && first.is_ok()
                    {
                        first = Err(e);
                    }
                }
            }
            // The step span closes with the last handle: the stream ends the step after the
            // record has it.
            self.end_step();
            drop(live);
            first?;
            let path = flow.steps[i].path.as_str().to_owned();
            report.steps.push((path.clone(), out.status));
            if let Some(v) = out.output {
                report.outputs.push((path, v));
            }
            if out.status == StepStatus::Failed {
                report.ok = false;
                break;
            }
            // A step that ends well while a cancel was asked for (it kept what it reached, like
            // `route.detailed`, or it never checked its job) is stored, and the run ends after
            // it as cancelled: no later step runs on a result that was cut short.
            if self.cancel.as_ref().is_some_and(CancelHandle::requested) {
                report.ok = false;
                report.cancelled = true;
                break;
            }
            last = Some(i);
        }
        Ok(report)
    }

    /// The live handle of step `i`: it opens the `step` span of the run of the session (so the
    /// stream sends the step begin), and holds the phase lists, so a debug build catches an
    /// unlisted phase.
    fn live_for(&self, flow: &Flow, i: usize) -> Live {
        crate::trace::ensure_subscriber();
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
        Live::for_step(
            self.stream.id(),
            path,
            &step.command,
            phases,
            optional,
            units,
        )
    }

    /// Puts the rows and stops of the step `path` (from the stream) into its record, between
    /// its diagnostics and its step end.
    fn add_rows(&self, events: &mut Vec<Event>, path: &str) {
        let rows = self.stream.take_rows(path);
        if rows.is_empty() {
            return;
        }
        let end = events.pop();
        events.extend(rows.into_iter().map(|r| Event {
            step: path.to_owned(),
            body: r.body,
        }));
        events.extend(end);
    }

    /// Before a step starts, and before the change log of the database restarts, syncs the kept
    /// values that its command names, in the pool of the run. The work is kept for the meter of
    /// the step ([`Session::pre_work`]); a command that names no analysis pays nothing. The sync
    /// runs on a job of its own that the cancel handle reaches (a cancel stops it), inside the
    /// phase `analyses` of the step, so `phases.json` shows its cost. A value whose sync fails
    /// is dropped with the note `KRN0012` on the step.
    fn prepare_analyses(&mut self, cx: &RunCx, command: &str, path: &str, live: &Live) {
        let wants = self
            .reg
            .command(command)
            .map_or(&[][..], |c| c.meta().analyses);
        if wants.is_empty() {
            return;
        }
        let job = Job::new(None);
        job.set_live(live);
        if let Some(c) = &self.cancel {
            c.attach(&job, path);
        }
        let _phase = live.phase("analyses");
        let ctx = &mut self.ctx;
        let (work, notes) = cx.pool.install(|| {
            let mut an = craft_kernel::take(&mut ctx.env);
            let saved = std::mem::replace(&mut ctx.env.job, job);
            let notes = an.prepare(&ctx.db, &mut ctx.env, &|n| wants.contains(&n));
            let work = ctx.env.job.analysis_work();
            ctx.env.job = saved;
            ctx.env.analyses = an;
            (work, notes)
        });
        self.pre_work.extend(work);
        self.pre_notes.extend(notes);
    }

    /// The end of the analyses of a step: a value that may cross a step and that the next step
    /// names stays as it is (an interactive step or a script keeps every such value, since the
    /// next command is not known); every other value goes. Nothing is synced here: the request
    /// that serves a kept value syncs it, on the meter, so a step pays nothing for a value that
    /// no later step reads. The step reports what the manager did, as the metrics
    /// `analysis.<name>.*` (work on the meter, builds, syncs, reused requests and the bytes of a
    /// value that stays).
    fn end_analyses(ctx: &mut Ctx, keep: Keep, failed: bool) {
        let mut an = craft_kernel::take(&mut ctx.env);
        if failed {
            // The step failed: nothing derived from its design stays.
            ctx.env.analyses = craft_kernel::Analyses::new();
            return;
        }
        let end = an.end_of_step(&ctx.db, &|n| keep.names(n));
        let work = ctx.env.job.analysis_work();
        let stats = an.report();
        let mut names: Vec<&'static str> = stats.iter().map(|r| r.0).collect();
        names.extend(work.iter().map(|w| w.0));
        names.sort_unstable();
        names.dedup();
        for name in names {
            let st = stats
                .iter()
                .find(|r| r.0 == name)
                .map(|r| r.1)
                .unwrap_or_default();
            let units = work.iter().find(|w| w.0 == name).map_or(0, |w| w.1);
            let bytes = end.kept.iter().find(|k| k.0 == name).map(|k| k.1);
            if units == 0 && bytes.is_none() && st == craft_kernel::Stats::default() {
                continue;
            }
            #[allow(clippy::cast_precision_loss, reason = "counts for metrics")]
            let rows = [
                ("work", Some(units as f64)),
                ("builds", Some(st.builds as f64)),
                ("syncs", Some(st.syncs as f64)),
                ("reused", Some(st.reused as f64)),
                ("bytes", bytes.map(|b| b as f64)),
            ];
            for (what, v) in rows {
                if let Some(v) = v {
                    ctx.env
                        .events
                        .metric(None, &format!("analysis.{name}.{what}"), v);
                }
            }
        }
        ctx.env.analyses = an;
    }

    /// Drops the live handles of the command context, so the `step` span closes with the
    /// handle of the caller.
    fn end_step(&mut self) {
        self.ctx.env.live = Live::none();
        self.ctx.env.events.set_live(Live::none());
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
                craft_format::IO0002,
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
        hash: craft_db::checkpoint::CheckpointHash,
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
        self.source_changed();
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
        let scx = match StepCx::new(&knobs) {
            Ok(x) => x,
            Err(d) => {
                let mut diags = Vec::new();
                push_late(&mut diags, d, path);
                return out_of(step, diags, Vec::new(), BTreeMap::new(), true, None);
            }
        };
        let scratch_dir = match self.step_scratch(path) {
            Ok(x) => x,
            Err(d) => {
                let mut diags = Vec::new();
                push_late(&mut diags, d, path);
                return out_of(step, diags, Vec::new(), BTreeMap::new(), true, None);
            }
        };
        let (in_facts, notes) = match self.acquire(flow, p, i, start, last) {
            Ok(x) => x,
            Err(d) => {
                let mut diags = Vec::new();
                push_late(&mut diags, d, path);
                return out_of(step, diags, Vec::new(), BTreeMap::new(), true, None);
            }
        };
        self.prepare_analyses(cx, &step.command, path, live);
        self.ctx.db.start_step();
        self.source_changed();
        // The analyses the next enabled step of the flow names stay.
        self.keep = Keep::Declared(
            p.steps[k + 1..]
                .iter()
                .map(|&n| &flow.steps[n])
                .find(|st| st.enabled)
                .and_then(|st| self.reg.command(&st.command))
                .map_or(&[], |c| c.meta().analyses),
        );
        let mut result = self.run_checked_step(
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
        self.keep = Keep::All;
        if result.failed {
            if let Err(d) = self.restore(flow, p, i) {
                self.accepted = None;
                push_late(&mut result.diags, d, path);
            }
            result.output = None;
        } else {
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

    /// Runs one checked command step on the in-memory design. This is the one place that
    /// runs a step inside its `step` span (opened by `Live::for_step` in `live_for`), which the
    /// stream, the phase recording and the trace read.
    /// It sets the environment of the step (job, knobs, seed, scratch, live output), runs
    /// the hooks and the command in the pool of the run, applies the diagnostic policy,
    /// checks the contract facts and saves the output. The flow runner (`run_step`) and the
    /// interactive session (`interactive_step`) both call it; the input, the restore after
    /// a failure and the undo history stay with the caller.
    #[allow(
        clippy::too_many_arguments,
        clippy::too_many_lines,
        reason = "shared checked step body, with boundary owned by the caller"
    )]
    fn run_checked_step(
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
        let readonly_before = (access == ExecutionAccess::DesignReadOnly).then(|| self.marker());
        let job = Job::new(scx.budget);
        job.set_live(live);
        if let Some(c) = &self.cancel {
            c.attach(&job, path);
        }
        // The analyses cross the step: what the step before kept for this one is served when
        // its key and epoch match.
        let analyses = std::mem::take(&mut self.ctx.env.analyses);
        self.ctx.env = Env {
            job,
            knobs,
            step: path.to_owned(),
            seed: scx.seed,
            hermetic: cx.hermetic,
            scratch: Some(scratch_dir.to_path_buf()),
            analyses,
            ..Env::default()
        };
        self.ctx.env.provided.put(Arc::clone(&self.workers));
        self.ctx.env.analyses.begin_step(&self.ctx.db);
        for (name, units) in std::mem::take(&mut self.pre_work) {
            let _ = self.ctx.env.job.charge_analysis(name, units);
        }
        let mut pipeline_error = None;
        if let Some(text) = &step.pipeline {
            match crate::pipeline::check(&self.reg, path, &step.command, text) {
                Ok(c) => self.ctx.env.pipeline = Some(Arc::new(c.plan())),
                Err(d) => pipeline_error = Some(d),
            }
        }
        self.ctx.env.live = live.clone();
        self.ctx.env.events.set_live(live.clone());
        if !self.stream_unseen && !self.stream.sees_step(path) {
            self.stream_unseen = true;
            self.ctx.env.emit(Diagnostic::new(
                codes::STREAM_UNSEEN,
                "the tracing subscriber has no stream layer, so the loop rows of the steps are \
                 missing from events.jsonl and from the live view",
            ));
        }
        for n in notes {
            self.ctx.env.emit(n);
        }
        for n in std::mem::take(&mut self.pre_notes) {
            self.ctx.env.emit(n);
        }
        let mut output = None;
        let mut failed = false;
        if step.enabled {
            let reg = Arc::clone(&self.reg);
            let ctx = &mut self.ctx;
            let span = ctx.env.live.step_span();
            let ran = match pipeline_error {
                Some(d) => Err(d),
                None => cx
                    .pool
                    .install(|| span.in_scope(|| run_parts(&reg, ctx, step))),
            };
            match ran {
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
        if !failed {
            // The values at rest check themselves once (`run.self_check`): a difference fails
            // the step.
            let ctx = &mut self.ctx;
            let errors = cx.pool.install(|| {
                let mut an = craft_kernel::take(&mut ctx.env);
                let errors = an.finish_step(&ctx.db, &mut ctx.env);
                ctx.env.analyses = an;
                errors
            });
            for d in errors {
                self.ctx.env.emit(d);
                failed = true;
            }
        }
        self.source_changed();
        // The end of the analyses chooses the values that stay and writes the metrics; it syncs
        // nothing (the sync is `prepare_analyses`, before the step that reads the value).
        let keep = self.keep;
        cx.pool
            .install(|| Self::end_analyses(&mut self.ctx, keep, failed));
        let (diags, metrics) = self.ctx.env.events.take_sorted();
        let backends = std::mem::take(&mut self.ctx.env.backends);
        let mut diags: Vec<SeqDiag> = diags
            .into_iter()
            .filter_map(|(task, seq, d)| {
                let final_diagnostic = p.policies[k].apply(d);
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
            push_late(&mut diags, d, path);
            failed = true;
        }
        if failed {
            // The design goes back to the input of the step: nothing derived from it stays.
            self.ctx.env.analyses = craft_kernel::Analyses::new();
        }
        // What the step dropped goes back to the system, not only to the allocator.
        craft_mmap::give_back_free_memory();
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
        Diagnostic::new(craft_api::diag::API0001, msg)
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
            (Some(craft_api::event::TaskKey(0)), 0, diag("c")),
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
