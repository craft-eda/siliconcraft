//! `execute`: one run of a flow, from the check to the run directory.
//!
//! The order is fixed: check the flow, load the resume input, check its facts, and only then
//! claim the run directory and build the sinks. A run that fails a check leaves nothing on disk.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use sc_api::diag::Diagnostic;
use sc_api::diag::Severity;
use sc_api::event::{Event, EventBody};
use sc_api::json::canonical_bytes;
use sc_api::live::LiveListener;
use serde::Serialize;

use crate::codes;
use crate::config::{config_local, config_lock};
use crate::flow::Flow;
use crate::policy::Policy;
use crate::prepare::Prepared;
use crate::prepare::{RunOptions, prepare};
use crate::registry::Registry;
use crate::rundir::RunDir;
use crate::session::{
    CancelHandle, FanOut, OpenRun, RunReport, Session, check_resume_facts, check_run_settings,
    finish_all, hash_of,
};
use crate::sink::jsonl::JsonlSink;
use crate::sink::live::LiveWriter;
#[cfg(feature = "parquet")]
use crate::sink::parquet::ParquetSink;
use crate::sink::sarif::SarifSink;
use crate::sink::{Sink, io_error};
use crate::store::{CheckpointStore, Loaded, load_input, tool_version};

/// Everything one run needs.
pub struct Invocation {
    /// The flow to run.
    pub flow: Flow,
    /// The options: `from`, `to`, `--set`, hermetic mode and the build id.
    pub opts: RunOptions,
    /// The run directory to claim. With `None` the run writes no run directory: its
    /// checkpoints go to a temporary folder that is removed afterwards. The SARIF file and
    /// the extra sinks are still written.
    pub run_dir: Option<PathBuf>,
    /// The run directory of an earlier run to resume from. It is only read.
    pub input_run: Option<PathBuf>,
    /// Where to write the SARIF log, if anywhere.
    pub sarif: Option<PathBuf>,
    /// Notes of the caller for the start of the run, such as an unknown build id. They are
    /// handled like the notes of the run itself.
    pub notes: Vec<Diagnostic>,
}

impl std::fmt::Debug for Invocation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Invocation")
            .field("run_dir", &self.run_dir)
            .field("input_run", &self.input_run)
            .field("sarif", &self.sarif)
            .finish_non_exhaustive()
    }
}

#[allow(
    clippy::expect_used,
    reason = "the values written here hold only strings, numbers and maps with string keys"
)]
fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<(), Diagnostic> {
    let v = serde_json::to_value(value).expect("a lock file serialises to JSON");
    let mut bytes = canonical_bytes(&v);
    bytes.push(b'\n');
    std::fs::write(path, bytes).map_err(|e| io_error("write", path, &e))
}

/// Loads the input of the first selected step, if it has one, and checks that it records the
/// facts the flow derives for that input step.
fn start_input(inv: &Invocation, p: &Prepared) -> Result<Option<Loaded>, Diagnostic> {
    let flow = &inv.flow;
    let Some(&first) = p.steps.first() else {
        return Ok(None);
    };
    let Some(j) = flow.steps[first].input else {
        return Ok(None);
    };
    let loaded = load_input(
        inv.input_run.as_deref(),
        &flow.steps[j].path,
        hash_of(p, flow, j)?,
        &tool_version(&inv.opts.build, &inv.opts.workers),
        inv.opts.hermetic,
    )?;
    check_resume_facts(p, flow, j, loaded.facts)?;
    Ok(Some(loaded))
}

/// The notes of a run start: those of the caller, then those of the run itself. `diag.policy`
/// applies to them like to any diagnostic. They belong to no step, so their step is empty.
///
/// # Errors
/// The note as an error if the policy denies it. Nothing is created yet at that point.
fn start_notes(
    reg: &Registry,
    inv: &Invocation,
    p: &Prepared,
    resumed: bool,
) -> Result<Vec<Event>, Diagnostic> {
    let mut notes = inv.notes.clone();
    if inv.input_run.is_some() && !resumed {
        notes.push(Diagnostic::new(
            codes::INPUT_RUN_UNUSED,
            "an input run was given, but the first selected step has no input step, so it is not read",
        ));
    }
    if cfg!(not(feature = "parquet")) {
        notes.push(Diagnostic::new(
            codes::PARQUET_OFF,
            "this build has no `parquet` feature, so `metrics.parquet` is not written",
        ));
    }
    let policy = Policy::from_knobs(p.res.global(), reg)?;
    let mut events = Vec::new();
    for d in notes.into_iter().filter_map(|d| policy.apply(d)) {
        if d.severity() == Severity::Error {
            return Err(d);
        }
        events.push(Event {
            step: String::new(),
            body: EventBody::Diagnostic {
                task: None,
                seq: u32::try_from(events.len()).unwrap_or(u32::MAX),
                diagnostic: Box::new(d),
            },
        });
    }
    Ok(events)
}

/// Creates the sinks of the run directory and the SARIF sink. If one cannot be created, the
/// sinks already built are finished.
fn file_sinks(
    reg: &Registry,
    inv: &Invocation,
    run: Option<&RunDir>,
    sinks: &mut Vec<Box<dyn Sink>>,
) -> Result<(), Diagnostic> {
    let built = (|| {
        if let Some(run) = run {
            sinks.push(Box::new(JsonlSink::create(&run.events())?));
            #[cfg(feature = "parquet")]
            sinks.push(Box::new(ParquetSink::create(&run.metrics())?));
        }
        if let Some(path) = &inv.sarif {
            sinks.push(Box::new(SarifSink::create(
                path,
                reg.codes().cloned().collect(),
                inv.opts.build.clone(),
            )?));
        }
        Ok(())
    })();
    if built.is_err() {
        let _ = finish_all(sinks);
    }
    built
}

/// Rewrites `config.lock` of the run directory `run_dir` for `flow`, through a temporary
/// file and a rename, so a reader never sees half a file. An interactive session calls it
/// after each accepted line; the file then holds the flow so far.
///
/// `p` is the check of `flow` (`prepare`), which the caller also runs the flow with, so the
/// lock and the run use the same hashes and the input files are read once. The lock holds
/// the selected steps and the steps on their input chains (the steps `p` has hashes for),
/// so a session that runs one new step at a time locks the chain that step builds on.
///
/// # Errors
/// The errors of [`config_lock`]; `IO0002` if the file cannot be written.
pub fn rewrite_config_lock(
    reg: &Registry,
    flow: &Flow,
    p: &Prepared,
    run_dir: &Path,
) -> Result<(), Diagnostic> {
    let hashed: Vec<usize> = (0..flow.steps.len())
        .filter(|&i| p.hashes.hashes.get(i).is_some_and(Option::is_some))
        .collect();
    rewrite_config_lock_steps(reg, flow, p, &hashed, run_dir)
}

/// [`rewrite_config_lock`] for the steps `steps` of `flow` (indices), such as every step of
/// an interactive session that ran. `p` must have hashes for them: a check of the whole flow
/// has hashes for every step.
///
/// # Errors
/// The errors of [`config_lock`] (`APP0304` for a step without a hash); `IO0002` if the
/// file cannot be written.
pub fn rewrite_config_lock_steps(
    reg: &Registry,
    flow: &Flow,
    p: &Prepared,
    steps: &[usize],
    run_dir: &Path,
) -> Result<(), Diagnostic> {
    let lock = config_lock(reg, flow, steps, &p.res, &p.hashes, &p.identity)?;
    let tmp = run_dir.join("config.lock.tmp");
    write_json(&tmp, &lock)?;
    let target = run_dir.join("config.lock");
    std::fs::rename(&tmp, &target).map_err(|e| io_error("write", &target, &e))
}

/// Runs a flow.
///
/// This is [`open_execution`], [`Session::run_in`] and [`OpenRun::finish`]. See
/// [`open_execution`] for what is checked before the run directory is claimed.
///
/// # Errors
/// The errors of [`open_execution`]; the first error of a sink. A failing step is no error:
/// it shows in the report.
pub fn execute(reg: Arc<Registry>, inv: Invocation) -> Result<RunReport, Diagnostic> {
    execute_with(reg, inv, Vec::new())
}

/// Runs a flow like [`execute`], with `extra` sinks before the sinks of the run, such as the
/// plain output of the command line.
///
/// # Errors
/// The errors of [`execute`].
pub fn execute_with(
    reg: Arc<Registry>,
    inv: Invocation,
    extra: Vec<Box<dyn Sink>>,
) -> Result<RunReport, Diagnostic> {
    let flow = inv.flow.clone();
    let opts = inv.opts.clone();
    let (mut session, mut run) = open_execution(reg, inv, extra, None, CancelHandle::default())?;
    let report = match run.take_checked() {
        Some(p) => session.run_in_prepared(&mut run, &flow, &p, &opts),
        None => session.run_in(&mut run, &flow, &opts),
    };
    let finished = run.finish();
    let report = report?;
    finished.map(|()| report)
}

/// Checks a run, claims its run directory and opens its sinks, without running a step.
///
/// Everything that can fail before a step runs is checked before the run directory is
/// claimed: the flow, the resume input and its facts, `config.lock` and `run.threads`. A run
/// that resumes always writes a new run directory and never writes the input run. The
/// sinks are `extra` first, then the files of the run directory and the SARIF file. The
/// session sends its live events to `live` and can be cancelled through
/// `cancel`. Run steps with [`Session::run_in`] (one or more calls) and end with
/// [`OpenRun::finish`].
///
/// # Errors
/// The errors of [`prepare`]; a run-start note that `diag.policy` denies; `APP0601` if the input run or its checkpoint is missing,
/// `APP0602` if it was written for other knobs, params or input files, `APP0605` under
/// `--hermetic` for another build, `APP0704` if it records other facts than the flow
/// derives, and `KRN0005` for a bad `run.threads` (all of these before any file is
/// created); `APP0501` if the run directory is in use; `IO0002` if a file cannot be
/// written.
#[allow(
    clippy::needless_pass_by_value,
    reason = "the signature takes the registry by value as the plan fixes"
)]
pub fn open_execution(
    reg: Arc<Registry>,
    inv: Invocation,
    extra: Vec<Box<dyn Sink>>,
    live: Option<Arc<dyn LiveListener>>,
    cancel: CancelHandle,
) -> Result<(Session, OpenRun), Diagnostic> {
    let live: Vec<Arc<dyn LiveListener>> = live.into_iter().collect();
    open(reg, inv, extra, live, cancel, false).map(|(s, r, _)| (s, r))
}

/// [`open_execution`] that also writes `live.jsonl` when the run has a run directory: the
/// [`LiveWriter`] is created right after the claim, its record adapter is the last sink
/// (after `extra` and the files of the run directory), and the session sends its live events to
/// `live` and then to the writer. The writer is returned so the caller can sample the work
/// of the running step into it ([`LiveWriter::sample`]).
///
/// # Errors
/// The errors of [`open_execution`]; `IO0002` if `live.jsonl` cannot be created.
#[allow(
    clippy::needless_pass_by_value,
    reason = "the same signature as `open_execution`"
)]
pub fn open_execution_live(
    reg: Arc<Registry>,
    inv: Invocation,
    extra: Vec<Box<dyn Sink>>,
    live: Vec<Arc<dyn LiveListener>>,
    cancel: CancelHandle,
) -> Result<(Session, OpenRun, Option<Arc<LiveWriter>>), Diagnostic> {
    open(reg, inv, extra, live, cancel, true)
}

/// The run of [`open_execution`] and [`open_execution_live`].
#[allow(
    clippy::needless_pass_by_value,
    clippy::type_complexity,
    reason = "the registry is shared by value; the tuple is the result of the callers"
)]
fn open(
    reg: Arc<Registry>,
    inv: Invocation,
    extra: Vec<Box<dyn Sink>>,
    mut live: Vec<Arc<dyn LiveListener>>,
    cancel: CancelHandle,
    live_file: bool,
) -> Result<(Session, OpenRun, Option<Arc<LiveWriter>>), Diagnostic> {
    let p = prepare(&reg, &inv.flow, &inv.opts)?;
    let start = start_input(&inv, &p)?;
    check_run_settings(&p)?;
    let notes = start_notes(&reg, &inv, &p, start.is_some())?;
    let lock = config_lock(&reg, &inv.flow, &p.steps, &p.res, &p.hashes, &p.identity)?;
    let store = match &inv.run_dir {
        Some(_) => None,
        None => Some(CheckpointStore::temp_resuming(
            &inv.opts.build,
            &inv.opts.workers,
            inv.input_run.clone(),
            inv.opts.hermetic,
        )?),
    };
    let mut session = Session::new(Arc::clone(&reg), inv.opts.build.clone(), &inv.opts.workers)?
        .with_cancel(cancel);
    let mut sinks: Vec<Box<dyn Sink>> = extra;
    let run = match &inv.run_dir {
        Some(root) => Some(RunDir::create(root)?),
        None => None,
    };
    if let Some(run) = &run {
        write_json(&run.config_lock(), &lock)?;
        write_json(&run.config_local(), &config_local(&reg, &p.res))?;
        session = session.with_work_dir(run.work());
        session.replace_store(Box::new(CheckpointStore::new(
            run,
            inv.input_run.clone(),
            &inv.opts.build,
            &inv.opts.workers,
            inv.opts.hermetic,
        )))?;
    }
    if let Some(store) = store {
        session.replace_store(Box::new(store))?;
    }
    file_sinks(&reg, &inv, run.as_ref(), &mut sinks)?;
    let writer = match &run {
        Some(run) if live_file => match LiveWriter::create_now(&run.live()) {
            Ok(w) => Some(Arc::new(w)),
            Err(e) => {
                let _ = finish_all(&mut sinks);
                return Err(e);
            }
        },
        _ => None,
    };
    if let Some(w) = &writer {
        sinks.push(w.sink());
        live.push(Arc::clone(w) as Arc<dyn LiveListener>);
    }
    match live.len() {
        0 => {}
        1 => session = session.with_live(live.remove(0)),
        _ => session = session.with_live(Arc::new(FanOut(live))),
    }
    let mut open = OpenRun::new(sinks, start, Some(p));
    let mut failed = None;
    if !notes.is_empty() {
        for s in open.sinks_mut() {
            if let Err(e) = s.events(&notes)
                && failed.is_none()
            {
                failed = Some(e);
            }
        }
    }
    if let Some(e) = failed {
        let _ = open.finish();
        return Err(e);
    }
    Ok((session, open, writer))
}

/// Execute the checked flow with Session-owned accepted publication.
/// # Errors
/// Returns the errors of [`execute`] or view attachment.
pub fn execute_with_views(
    reg: Arc<Registry>,
    inv: Invocation,
    publisher: crate::view::ViewPublisher,
) -> Result<RunReport, Diagnostic> {
    let flow = inv.flow.clone();
    let opts = inv.opts.clone();
    let (session, mut run) = open_execution(reg, inv, Vec::new(), None, CancelHandle::default())?;
    let mut session = match session.with_views(publisher) {
        Ok(session) => session,
        Err(error) => {
            let _ = run.finish();
            return Err(error);
        }
    };
    let report = match run.take_checked() {
        Some(p) => session.run_in_prepared(&mut run, &flow, &p, &opts),
        None => session.run_in(&mut run, &flow, &opts),
    };
    let finished = run.finish();
    let report = report?;
    finished.map(|()| report)
}
