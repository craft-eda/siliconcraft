//! Flow scripts: the language-neutral core.
//!
//! A flow script calls registry commands one after the other in one process, on the design
//! in memory, reads their outputs and decides what to run next. A front end binds one
//! language to this core: it reads the [`CallTable`], turns each command call of the script
//! into a [`Call`], and converts [`Value`]s to and from its own types. The core knows no
//! language.
//!
//! One script is one run ([`ScriptRun`]): one run id, one session, no child process, no
//! journal and no step cache. Every call is a checked step through the one step entry point
//! of the session, so it gets the step span, the phases, the policy, the contracts and the
//! record of a flow step. No checkpoint is written between calls, except the one of a step that
//! ends well while a cancel is asked for (`APP1334`); `checkpoint.save` and
//! `checkpoint.load` are the only resume. A failed call puts the design back as it was before
//! the call, so the front end can catch the error and go on.

mod glob;
mod naming;
mod store;
mod table;
mod value;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use craft_api::diag::{Diagnostic, Location};
use craft_api::event::{Event, EventBody, StepStatus};
use craft_api::knob::{KnobType, KnobValue, KnobValues};
use serde::Serialize;

pub use glob::{GlobRequest, GlobTypes, MAX_PATHS as GLOB_MAX_PATHS, MAX_READ as GLOB_MAX_READ};
pub use table::{CallTable, Entry, Field, LABEL, Param, ParamType};
pub use value::Value;

use crate::codes;
use crate::config::{Identity, StepHashes, config_lock};
use crate::flow::{Flow, Step, StepPath};
use crate::prepare::RunOptions;
use crate::registry::Registry;
use crate::run::{Invocation, write_json};
use crate::rundir::RunDir;
use crate::session::{CancelHandle, OpenRun, RunReport, ScriptCx, Session};
use crate::sink::{Sink, io_error};
use crate::store::{CheckpointStore, tool_version};
use crate::stream::StreamListener;
use crate::stream::file::StreamWriter;

/// A script language this tool knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Language {
    /// The file extension of its scripts, without the dot.
    pub extension: &'static str,
}

/// The script languages, by extension. A file with another extension is a TOML flow.
pub const LANGUAGES: &[Language] = &[Language { extension: "tcl" }];

/// The script language of `path`, or `None` for a TOML flow.
#[must_use]
pub fn language_of(path: &Path) -> Option<&'static Language> {
    let ext = path.extension()?.to_str()?;
    LANGUAGES.iter().find(|l| l.extension == ext)
}

/// The error for the run option `option` (such as `--from`) given with a flow script.
#[must_use]
pub fn flow_option(option: &str) -> Diagnostic {
    Diagnostic::new(
        codes::SCRIPT_FLOW_OPTION,
        format!(
            "`{option}` selects or resumes the steps of a TOML flow and does not apply to a flow \
             script; use `checkpoint.save` and `checkpoint.load` in the script"
        ),
    )
}

/// The names of the functions of the core that a front end binds besides the call table.
/// No registry command may take one of them (`APP0037`).
pub const CORE_FUNCTIONS: &[&str] = &[
    "checkpoint.save",
    "checkpoint.load",
    "knob",
    "source",
    "print",
];

/// The default of [`ScriptLimits::max_calls`].
pub const DEFAULT_MAX_CALLS: u64 = 1_000_000;

/// The evaluation limits of the core. A front end adds its own (recursion, memory).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScriptLimits {
    /// The most calls a run makes: commands, `checkpoint.save` and `checkpoint.load`.
    pub max_calls: u64,
}

impl Default for ScriptLimits {
    fn default() -> Self {
        ScriptLimits {
            max_calls: DEFAULT_MAX_CALLS,
        }
    }
}

/// The front end of a run, as recorded in `script.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FrontEndInfo {
    /// The name, such as `tcl`.
    pub name: String,
    /// The version of the front end with its interpreter.
    pub version: String,
}

/// Where a call is in the script: a byte range of a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Position {
    /// The file, as the front end names it.
    pub file: String,
    /// The first byte.
    pub start: u32,
    /// One past the last byte.
    pub end: u32,
}

impl Position {
    fn location(&self) -> Location {
        Location::Span {
            file: self.file.clone(),
            start: self.start.into(),
            end: self.end.into(),
        }
    }
}

/// The option of every call that sets knobs for that call alone: the step knobs of a TOML
/// flow. The registry refuses a command that declares a parameter of this name (`APP0060`).
pub const KNOBS: &str = "knobs";

/// One command call of a script.
#[derive(Debug, Clone)]
pub struct Call<'a> {
    /// The command, an entry of the call table.
    pub command: &'a str,
    /// The arguments by parameter name, in the order of the script; `label` among them.
    pub args: Vec<(String, Value)>,
    /// The knobs of this call alone, by name, in the order of the script: the step knobs of a
    /// TOML flow, over the knobs the script set with `knob set`.
    pub knobs: Vec<(String, Value)>,
    /// The user procedures the call is in, outermost first. Each name is one step path
    /// segment.
    pub procs: &'a [String],
    /// Where the call is in the script.
    pub at: Option<Position>,
}

/// A script error: a failed command, or a call the core refused. It carries the diagnostic
/// code, the message, the step path of a failed command and the position of the call. A
/// front end that catches an error and raises it again passes the same `ScriptError` (or
/// [`ScriptError::front_end`] with the same diagnostic) to the end of the run, so the record
/// holds it once.
#[derive(Debug, Clone, PartialEq)]
pub struct ScriptError {
    diagnostic: Diagnostic,
    /// The diagnostic is in the record already (the error of a step that ran).
    recorded: bool,
}

impl ScriptError {
    fn new(mut d: Diagnostic, at: Option<&Location>) -> ScriptError {
        if let Some(at) = at {
            d.locations.push(at.clone());
        }
        ScriptError {
            diagnostic: d,
            recorded: false,
        }
    }

    /// An error of the front end itself (a syntax error, a limit of its own), which ends
    /// the run like an error of the core.
    #[must_use]
    pub fn front_end(d: Diagnostic) -> ScriptError {
        ScriptError {
            diagnostic: d,
            recorded: false,
        }
    }

    /// The diagnostic: code, message, step path and the position of the call.
    #[must_use]
    pub fn diagnostic(&self) -> &Diagnostic {
        &self.diagnostic
    }

    /// The diagnostic code, such as `APP1305`.
    #[must_use]
    pub fn code(&self) -> &str {
        self.diagnostic.code().as_str()
    }

    /// The step path of the failed command, if a command failed.
    #[must_use]
    pub fn step(&self) -> Option<&str> {
        self.diagnostic.step.as_deref()
    }

    /// True for an error that ends the script whatever the script does: a cancelled run
    /// (`APP1317`), the call limit (`APP1309`) and a lost design (`APP1314`). A front end
    /// does not let the script catch it. The core refuses every later call with the same
    /// error, so a front end that lets it be caught still makes no progress.
    #[must_use]
    pub fn fatal(&self) -> bool {
        let code = self.diagnostic.code();
        code == codes::SCRIPT_CANCELLED
            || code == codes::SCRIPT_CALL_LIMIT
            || code == codes::SCRIPT_RESTORE
    }
}

/// What a script run did.
#[derive(Debug, Clone, PartialEq)]
pub struct ScriptReport {
    /// The calls that ran as steps, with how each ended, and their outputs. `ok` is false if
    /// any of them failed, also when the script caught the error.
    pub report: RunReport,
    /// The error that ended the script, if one did.
    pub error: Option<ScriptError>,
    /// The step path and the output of the last command call, if that call ran to the end.
    /// `None` when the last call was refused or failed, also when the script caught the error:
    /// never the output of an earlier call.
    pub last_output: Option<(String, serde_json::Value)>,
}

/// Everything one script run needs.
#[derive(Debug)]
pub struct ScriptInvocation {
    /// The script file.
    pub script: PathBuf,
    /// The library folders a script may source files from, besides its own folder.
    pub libraries: Vec<PathBuf>,
    /// The options: `--set`, hermetic mode, the build and the workers. `from` and `to` must
    /// be `None`.
    pub opts: RunOptions,
    /// The run directory to claim, as for a flow.
    pub run_dir: Option<PathBuf>,
    /// Where to write the SARIF log, if anywhere.
    pub sarif: Option<PathBuf>,
    /// Notes of the caller for the start of the run.
    pub notes: Vec<Diagnostic>,
    /// The evaluation limits of the core.
    pub limits: ScriptLimits,
}

/// A front end: binds one language to the core.
pub trait FrontEnd {
    /// The name and the version of the front end.
    fn info(&self) -> FrontEndInfo;

    /// Evaluates the script of `run` ([`ScriptRun::text`]) and gives the run back with the
    /// error that ended the script, if one did. The run is passed by value, so an interpreter
    /// that owns its context (such as the Tcl one) can hold it while the script runs.
    fn run(&mut self, run: ScriptRun) -> (ScriptRun, Result<(), ScriptError>);
}

/// One file of `script.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct FileRecord {
    /// The path as the script or the command line gave it.
    path: String,
    /// The blake3 digest of its bytes.
    digest: String,
}

/// One `glob` call of `script.json`: its patterns as given and the paths it returned.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct GlobRecord {
    patterns: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    directory: Option<String>,
    paths: Vec<String>,
}

/// The `script.json` file of a run.
#[derive(Debug, Clone, Serialize)]
struct ScriptRecord {
    format: u32,
    front_end: FrontEndInfo,
    script: FileRecord,
    sourced: Vec<FileRecord>,
    globs: Vec<GlobRecord>,
}

/// The calls of a run for `config.lock`: the steps with their hashes and input digests.
struct LockSteps {
    steps: Vec<Step>,
    hashes: StepHashes,
}

/// A script run: the session, the open sinks and the state of the calls.
pub struct ScriptRun {
    reg: Arc<Registry>,
    session: Session,
    run: Option<OpenRun>,
    opts: RunOptions,
    cx: ScriptCx,
    table: CallTable,
    namer: naming::Namer,
    limits: ScriptLimits,
    calls: u64,
    knobs: KnobValues,
    /// The knobs the script set with `knob set`, for the calls after it.
    script_knobs: std::collections::BTreeMap<String, KnobValue>,
    text: String,
    script: PathBuf,
    /// The canonical folders a script may source from: its own, then the libraries.
    folders: Vec<PathBuf>,
    record: ScriptRecord,
    checkpoints: CheckpointStore,
    run_dir: Option<RunDir>,
    lock: LockSteps,
    report: RunReport,
    cancel: CancelHandle,
    /// The error diagnostics of the failed steps, as recorded, so an error that the front
    /// end carried through and raised again is not recorded twice.
    recorded: Vec<Diagnostic>,
    /// The output of the last command call, if it ran to the end.
    last_output: Option<(String, serde_json::Value)>,
}

impl std::fmt::Debug for ScriptRun {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScriptRun")
            .field("script", &self.script)
            .field("calls", &self.calls)
            .finish_non_exhaustive()
    }
}

fn digest(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

/// Reads `path` as UTF-8 text with its digest.
fn read_text(path: &Path) -> Result<(String, String), Diagnostic> {
    let bytes = std::fs::read(path).map_err(|e| io_error("read", path, &e))?;
    let d = digest(&bytes);
    let text = String::from_utf8(bytes).map_err(|_| {
        Diagnostic::new(
            codes::SCRIPT_NOT_TEXT,
            format!("`{}` is not UTF-8 text", path.display()),
        )
    })?;
    Ok((text, d))
}

fn canonical(path: &Path) -> Result<PathBuf, Diagnostic> {
    path.canonicalize()
        .map_err(|e| io_error("resolve", path, &e))
}

impl ScriptRun {
    /// Reads the script, claims the run directory and opens the sinks, like
    /// [`crate::run::open_execution_live`] for a flow with no step: `config.lock` and
    /// `config.local` are written, then `config.lock` again with the calls when the run
    /// finishes. The session keeps no checkpoint between calls.
    ///
    /// # Errors
    /// `APP1302` if `from` or `to` is set; `IO0002` if the script or a library folder cannot
    /// be read; `APP1312` if the script is not UTF-8; the errors of
    /// [`crate::run::open_execution_live`].
    #[allow(
        clippy::needless_pass_by_value,
        reason = "the registry is shared by value, as for a flow"
    )]
    pub fn open(
        reg: Arc<Registry>,
        inv: ScriptInvocation,
        front_end: FrontEndInfo,
        extra: Vec<Box<dyn Sink>>,
        live: Vec<Arc<dyn StreamListener>>,
        cancel: CancelHandle,
    ) -> Result<(ScriptRun, Option<Arc<StreamWriter>>), Diagnostic> {
        if inv.opts.from.is_some() {
            return Err(flow_option("--from"));
        }
        if inv.opts.to.is_some() {
            return Err(flow_option("--to"));
        }
        let (text, script_digest) = read_text(&inv.script)?;
        let folder = inv
            .script
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut folders = vec![canonical(folder)?];
        for l in &inv.libraries {
            folders.push(canonical(l)?);
        }
        let empty = Flow {
            knobs: toml::Table::new(),
            steps: Vec::new(),
        };
        let knobs = crate::resolve::resolve(&reg, &empty, &inv.opts.set)?
            .global()
            .clone();
        let opts = inv.opts.clone();
        let flow_inv = Invocation {
            flow: empty,
            opts: inv.opts,
            run_dir: inv.run_dir,
            input_run: None,
            sarif: inv.sarif,
            notes: inv.notes,
        };
        let (mut session, mut run, writer, run_dir) = crate::run::open(
            Arc::clone(&reg),
            flow_inv,
            extra,
            live,
            cancel.clone(),
            true,
        )?;
        let _ = run.take_checked();
        let rest = (|| {
            session.replace_store(Box::new(store::ScriptStore))?;
            let checkpoints = match &run_dir {
                Some(r) => CheckpointStore::new(r, None, &opts.build, &opts.workers, opts.hermetic),
                None => {
                    CheckpointStore::temp_resuming(&opts.build, &opts.workers, None, opts.hermetic)?
                }
            };
            let cx = Session::script_cx(&knobs, opts.hermetic)?;
            Ok::<_, Diagnostic>((checkpoints, cx))
        })();
        let (checkpoints, cx) = match rest {
            Ok(x) => x,
            Err(e) => {
                let _ = run.finish();
                return Err(e);
            }
        };
        let script_run = ScriptRun {
            table: CallTable::new(&reg),
            reg,
            session,
            run: Some(run),
            opts,
            cx,
            namer: naming::Namer::default(),
            limits: inv.limits,
            calls: 0,
            knobs,
            script_knobs: std::collections::BTreeMap::new(),
            text,
            record: ScriptRecord {
                format: 1,
                front_end,
                script: FileRecord {
                    path: inv.script.display().to_string(),
                    digest: script_digest,
                },
                sourced: Vec::new(),
                globs: Vec::new(),
            },
            script: inv.script,
            folders,
            checkpoints,
            run_dir,
            lock: LockSteps {
                steps: Vec::new(),
                hashes: StepHashes {
                    hashes: Vec::new(),
                    inputs: Vec::new(),
                },
            },
            report: RunReport::started(),
            cancel,
            recorded: Vec::new(),
            last_output: None,
        };
        Ok((script_run, writer))
    }

    /// The text of the script.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The script file.
    #[must_use]
    pub fn script(&self) -> &Path {
        &self.script
    }

    /// The call table: every registry command with its parameters and `label`.
    #[must_use]
    pub fn table(&self) -> &CallTable {
        &self.table
    }

    /// The design in memory.
    #[must_use]
    pub fn db(&self) -> &craft_db::Db {
        self.session.db()
    }

    /// The checkpoint hash of the design in memory, `None` after a lost design (`APP1314`).
    #[must_use]
    #[doc(hidden)]
    pub fn design_hash(&self) -> Option<String> {
        self.session.script_hash().map(|h| h.to_string())
    }

    fn sinks(&mut self) -> &mut [Box<dyn Sink>] {
        match &mut self.run {
            Some(r) => r.sinks_mut(),
            None => &mut [],
        }
    }

    /// The cancel error `APP1317` at `at` if the run was cancelled.
    fn cancel_error(&self, at: Option<&Location>) -> Result<(), ScriptError> {
        if self.cancel.requested() {
            return Err(ScriptError::new(
                Diagnostic::new(
                    codes::SCRIPT_CANCELLED,
                    "the run was cancelled, so the script makes no more calls",
                ),
                at,
            ));
        }
        Ok(())
    }

    /// Checks whether the run was cancelled, for a front end that evaluates the script
    /// between calls (a loop that calls no command). Counts no call.
    ///
    /// # Errors
    /// `APP1317` if the run was cancelled. The error is fatal.
    pub fn check_cancel(&self, at: Option<&Position>) -> Result<(), ScriptError> {
        self.cancel_error(at.map(Position::location).as_ref())
    }

    /// Refuses a call after a cancel (`APP1317`), and counts one call against the call
    /// limit.
    fn count(&mut self, at: Option<&Location>) -> Result<(), ScriptError> {
        self.cancel_error(at)?;
        self.calls = self.calls.saturating_add(1);
        if self.calls > self.limits.max_calls {
            return Err(ScriptError::new(
                Diagnostic::new(
                    codes::SCRIPT_CALL_LIMIT,
                    format!(
                        "the script made more than {} calls, the call limit of the run",
                        self.limits.max_calls
                    ),
                ),
                at,
            ));
        }
        Ok(())
    }

    /// Runs one command call as a step and returns its output.
    ///
    /// # Errors
    /// `APP1309` over the call limit; `APP1303` to `APP1307` for a call that does not fit
    /// the call table; `APP1308` for a bad procedure name or label; the errors of preparing
    /// the step (such as a fact the command requires that does not hold); `APP1314` after a
    /// lost design; the first error of a failed command, with its step path; `APP1313` for an
    /// output integer that does not fit. Every error carries the position of the call.
    pub fn call(&mut self, call: &Call<'_>) -> Result<Value, ScriptError> {
        let at = call.at.as_ref().map(Position::location);
        let at = at.as_ref();
        self.last_output = None;
        self.count(at)?;
        let fail = |d: Diagnostic| ScriptError::new(d, at);
        let (params, label) = self.table.params(call.command, &call.args).map_err(fail)?;
        // The command's own check of its parameters, with its own code: the code a flow
        // step with the same parameters fails with.
        if let Some(cmd) = self.reg.command(call.command)
            && let Err(d) = cmd.validate_json(&params)
        {
            return Err(fail(d));
        }
        let path = self
            .namer
            .path(call.procs, call.command, label.as_deref())
            .map_err(fail)?;
        let knobs = self.step_knobs(call).map_err(fail)?;
        let step = Step {
            path: path.clone(),
            command: call.command.to_owned(),
            params,
            knobs,
            pipeline: None,
            enabled: true,
            input: None,
            pre: Vec::new(),
            post: Vec::new(),
        };
        let sinks: &mut [Box<dyn Sink>] = match &mut self.run {
            Some(r) => r.sinks_mut(),
            None => &mut [],
        };
        let done = self
            .session
            .run_script_step(&self.cx, step.clone(), &self.opts, at, sinks)
            .map_err(fail)?;
        self.lock.steps.push(step);
        self.lock.hashes.hashes.push(Some(done.hash));
        self.lock.hashes.inputs.push(done.inputs);
        let name = path.as_str().to_owned();
        self.report.steps.push((name.clone(), done.status));
        if let Some(e) = done.sink_error {
            if done.status == StepStatus::Failed {
                self.report.ok = false;
            } else if let Some(v) = done.output {
                self.report.outputs.push((name, v));
            }
            return Err(fail(e));
        }
        if done.status == StepStatus::Failed {
            self.report.ok = false;
            let d = done.error.unwrap_or_else(|| {
                Diagnostic::new(
                    craft_kernel::codes::SILENT_FAILURE,
                    format!("step `{name}` failed and its error was dropped by the policy"),
                )
                .with_step(Some(name.clone()))
            });
            self.recorded.push(d.clone());
            return Err(ScriptError {
                diagnostic: d,
                recorded: true,
            });
        }
        if self.cancel.requested() {
            // A step that ended well while a cancel was asked for kept what it reached, and the
            // script makes no more calls: the design goes to the checkpoints of the run, as the
            // run of a TOML flow stores the step.
            self.session
                .script_save(&mut self.checkpoints, &path)
                .map_err(fail)?;
            let note = Diagnostic::new(
                codes::SCRIPT_CANCEL_SAVED,
                format!(
                    "the run was cancelled in step `{name}`, which kept its result; the design is saved as `{name}.sckpt` in the folder `checkpoints` of the run"
                ),
            );
            self.run_note(note).map_err(fail)?;
        }
        let output = done.output.unwrap_or(serde_json::Value::Null);
        let value = Value::from_json(&output).map_err(|d| fail(d.with_step(Some(name.clone()))));
        if value.is_ok() {
            self.last_output = Some((name.clone(), output.clone()));
        }
        self.report.outputs.push((name, output));
        value
    }

    /// The knobs of the step of `call`, as a step `knobs` table of a TOML flow: the knobs the
    /// script set that the command can read (every knob that is not semantic, and the semantic
    /// ones in its namespaces), then the knobs of the call itself. The preparation of the step
    /// checks the table as it checks a step table of a flow (`APP0201`, `APP0204`, `APP0205`,
    /// `APP0206`, `API0004`).
    fn step_knobs(&self, call: &Call<'_>) -> Result<toml::Table, Diagnostic> {
        let mut table = toml::Table::new();
        if !self.script_knobs.is_empty() {
            // A call has no hooks and no pipeline: its namespaces are those of its command.
            let ns: Vec<&str> = self
                .reg
                .command(call.command)
                .map(|c| c.meta().knobs.to_vec())
                .unwrap_or_default();
            for (name, v) in &self.script_knobs {
                let semantic = self.reg.knob(name).is_some_and(|d| d.class.is_semantic());
                if (!semantic || crate::resolve::readable(name, &ns))
                    && let Some(t) = knob_toml(v)
                {
                    table.insert(name.clone(), t);
                }
            }
        }
        let mut given = std::collections::BTreeSet::new();
        for (name, v) in &call.knobs {
            if !given.insert(name.as_str()) {
                return Err(Diagnostic::new(
                    crate::codes::KNOB_TWICE,
                    format!("knob `{name}` is set twice in the knobs of one call"),
                ));
            }
            table.insert(name.clone(), value_toml(v));
        }
        Ok(table)
    }

    /// The type of the knob `name`, for a front end that reads knob values by type.
    #[must_use]
    pub fn knob_type(&self, name: &str) -> Option<&KnobType> {
        self.reg.knob(name).map(|d| &d.ty)
    }

    /// The value of the knob `name` for the next call: the default, then the value the script
    /// set with `knob set`, then `--set`, which wins as it wins over the knob tables of a flow.
    ///
    /// # Errors
    /// `APP1310` for a knob that is not registered.
    pub fn knob(&self, name: &str, at: Option<&Position>) -> Result<Value, ScriptError> {
        match (self.reg.knob(name), self.knobs.get(name)) {
            (Some(_), Some(v)) => {
                let v = match self.script_knobs.get(name) {
                    Some(own) if !self.knobs.is_given(name) => own,
                    _ => v,
                };
                Ok(Value::from_knob(v))
            }
            _ => Err(ScriptError::new(
                Diagnostic::new(
                    codes::SCRIPT_KNOB_UNKNOWN,
                    format!("`{name}` is not a knob"),
                ),
                at.map(Position::location).as_ref(),
            )),
        }
    }

    /// `knob set name value`: sets the knob `name` for every later call, as the flow `[knobs]`
    /// table sets it for every step. A `--set` value of the same knob still wins.
    ///
    /// # Errors
    /// `APP1326` for a knob that is not registered; `APP1327` for a knob of the whole run
    /// (`run.threads`); `APP0203` for a value that is no knob value; `API0004` for a value
    /// that does not fit the knob.
    pub fn set_knob(
        &mut self,
        name: &str,
        value: &Value,
        at: Option<&Position>,
    ) -> Result<(), ScriptError> {
        let at = at.map(Position::location);
        let fail = |d: Diagnostic| ScriptError::new(d, at.as_ref());
        let Some(def) = self.reg.knob(name) else {
            return Err(fail(Diagnostic::new(
                codes::SCRIPT_KNOB_SET_UNKNOWN,
                format!("`{name}` is not a knob, so a script cannot set it"),
            )));
        };
        if crate::resolve::RUN_SCOPED.contains(&name) {
            return Err(fail(Diagnostic::new(
                codes::SCRIPT_KNOB_RUN_LEVEL,
                format!(
                    "knob `{name}` applies to the whole run, so a script cannot set it; give it \
                     with `--set`"
                ),
            )));
        }
        let v = craft_cmd_base::knob_value(name, &value_toml(value)).map_err(fail)?;
        let v = def.check(&v).map_err(fail)?;
        self.script_knobs.insert(name.to_owned(), v);
        Ok(())
    }

    /// `checkpoint.save name`: writes the design in memory to the checkpoints of the run
    /// under `name` and returns the path of the file.
    ///
    /// # Errors
    /// `APP1309` over the call limit; `APP1315` for a bad name; `APP1314` after a lost
    /// design; the errors of the store.
    pub fn checkpoint_save(
        &mut self,
        name: &str,
        at: Option<&Position>,
    ) -> Result<Value, ScriptError> {
        let at = at.map(Position::location);
        let at = at.as_ref();
        self.count(at)?;
        let path = StepPath::parse(name).map_err(|_| {
            ScriptError::new(
                Diagnostic::new(
                    codes::SCRIPT_CHECKPOINT_NAME,
                    format!(
                        "checkpoint name `{name}` is not valid: use dot-separated segments of \
                         lower-case letters, digits and underscores, each starting with a letter"
                    ),
                ),
                at,
            )
        })?;
        self.session
            .script_save(&mut self.checkpoints, &path)
            .map_err(|d| ScriptError::new(d, at))?;
        Ok(Value::Str(
            self.checkpoints.file_of(&path).display().to_string(),
        ))
    }

    /// `checkpoint.load path`: replaces the design in memory with the checkpoint file `path`.
    /// The next call continues from its hash and facts.
    ///
    /// # Errors
    /// `APP1309` over the call limit; the errors of the checkpoint reader; `APP0605` under
    /// `--hermetic` for a checkpoint of another build; the first error of a sink.
    pub fn checkpoint_load(
        &mut self,
        path: &Path,
        at: Option<&Position>,
    ) -> Result<(), ScriptError> {
        let at = at.map(Position::location);
        let at = at.as_ref();
        self.count(at)?;
        let fail = |d: Diagnostic| ScriptError::new(d, at);
        let name = StepPath::parse("checkpoint.load").map_err(fail)?;
        let tool = tool_version(&self.opts.build, &self.opts.workers);
        let (loaded, hash) =
            crate::store::load_file(path, &name, &tool, self.opts.hermetic).map_err(fail)?;
        let notes = loaded.notes.clone();
        self.session.script_load(loaded, hash);
        for n in notes {
            self.run_note(n.with_step(None)).map_err(fail)?;
        }
        Ok(())
    }

    /// Reads the file `path` for the front end to source. A relative path is relative to the
    /// folder of the file `from` that sources it (the script when `None`). Only files under
    /// the folder of the script or a library folder are read. The run records the file and
    /// its digest in `script.json`. Returns the text and the canonical path of the file,
    /// which the front end passes as `from` when that file sources another.
    ///
    /// # Errors
    /// `IO0002` if the file cannot be read; `APP1311` outside the folders; `APP1312` if it is
    /// not UTF-8.
    pub fn source(
        &mut self,
        path: &Path,
        from: Option<&Path>,
        at: Option<&Position>,
    ) -> Result<(String, PathBuf), ScriptError> {
        let at = at.map(Position::location);
        let at = at.as_ref();
        let fail = |d: Diagnostic| ScriptError::new(d, at);
        let full = if path.is_absolute() {
            path.to_path_buf()
        } else {
            let base = match from.and_then(Path::parent) {
                Some(p) if !p.as_os_str().is_empty() => canonical(p).map_err(fail)?,
                Some(_) => canonical(Path::new(".")).map_err(fail)?,
                None => self.folders[0].clone(),
            };
            base.join(path)
        };
        let real = canonical(&full).map_err(fail)?;
        if !self.folders.iter().any(|f| real.starts_with(f)) {
            return Err(fail(Diagnostic::new(
                codes::SCRIPT_SOURCE_OUTSIDE,
                format!(
                    "`{}` is outside the folder of the script and the library folders",
                    path.display()
                ),
            )));
        }
        let (text, d) = read_text(&real).map_err(fail)?;
        let rec = FileRecord {
            path: path.display().to_string(),
            digest: d,
        };
        if !self.record.sourced.contains(&rec) {
            self.record.sourced.push(rec);
        }
        Ok((text, real))
    }

    /// `glob`: the files and folders that match the patterns of `req`, read only under the
    /// folder of the script and the library folders, sorted in byte order, each once. A relative
    /// pattern is relative to `req.directory`, else to the current folder, as the file paths of
    /// command parameters are. The run records the patterns and the paths in `script.json`.
    ///
    /// # Errors
    /// `APP1329` for a folder or a path outside the allowed folders (links resolved);
    /// `APP1330` for a pattern with `[` or `{`; `APP1331` over the bounds; `APP1332` when
    /// nothing matches and `req.nocomplain` is false; `IO0002` for a folder that cannot be
    /// read.
    pub fn glob(
        &mut self,
        req: &GlobRequest,
        at: Option<&Position>,
    ) -> Result<Vec<String>, ScriptError> {
        let at = at.map(Position::location);
        let paths = glob::glob(req, &self.folders).map_err(|d| ScriptError::new(d, at.as_ref()))?;
        let rec = GlobRecord {
            patterns: req.patterns.clone(),
            directory: req.directory.clone(),
            paths: paths.clone(),
        };
        if !self.record.globs.contains(&rec) {
            self.record.globs.push(rec);
        }
        Ok(paths)
    }

    /// Writes a line the script printed to the run log, as the note `APP1316`.
    ///
    /// # Errors
    /// The first error of a sink.
    pub fn print(&mut self, line: &str) -> Result<(), ScriptError> {
        self.run_note(Diagnostic::new(codes::SCRIPT_PRINT, line))
            .map_err(ScriptError::front_end)
    }

    /// Sends a diagnostic of the run (no step) to the sinks.
    fn run_note(&mut self, d: Diagnostic) -> Result<(), Diagnostic> {
        let events = [Event {
            step: String::new(),
            body: EventBody::Diagnostic {
                task: None,
                seq: 0,
                diagnostic: Box::new(d),
            },
        }];
        let mut first = Ok(());
        for s in self.sinks() {
            if let Err(e) = s.events(&events)
                && first.is_ok()
            {
                first = Err(e);
            }
        }
        first
    }

    /// Ends the run: records the error that ended the script (unless the record has it from
    /// its step), rewrites `config.lock` with the calls, writes `script.json` and finishes
    /// the sinks.
    ///
    /// # Errors
    /// The errors of `config.lock`, `IO0002` for a file that cannot be written, and the
    /// first error of a sink. A failed call is no error: it is in the report.
    pub fn finish(mut self, result: Result<(), ScriptError>) -> Result<ScriptReport, Diagnostic> {
        let error = result.err();
        let written = self.write_records(error.as_ref());
        let finished = self.run.take().map_or(Ok(()), OpenRun::finish);
        written?;
        finished?;
        Ok(ScriptReport {
            report: self.report,
            error,
            last_output: self.last_output,
        })
    }

    fn write_records(&mut self, error: Option<&ScriptError>) -> Result<(), Diagnostic> {
        if let Some(e) = error
            && !e.recorded
            && !self.recorded.contains(&e.diagnostic)
        {
            self.run_note(e.diagnostic.clone())?;
        }
        let Some(dir) = &self.run_dir else {
            return Ok(());
        };
        let flow = Flow {
            knobs: toml::Table::new(),
            steps: self.lock.steps.clone(),
        };
        let res = crate::resolve::resolve(&self.reg, &flow, &self.opts.set)?;
        let all: Vec<usize> = (0..flow.steps.len()).collect();
        let lock = config_lock(
            &self.reg,
            &flow,
            &all,
            &res,
            &self.lock.hashes,
            &Identity::new(&self.opts.build, &self.opts.workers),
        )?;
        let tmp = dir.root().join("config.lock.tmp");
        write_json(&tmp, &lock)?;
        let target = dir.config_lock();
        std::fs::rename(&tmp, &target).map_err(|e| io_error("write", &target, &e))?;
        write_json(&dir.script(), &self.record)
    }
}

/// The TOML form of a knob value, as a step `knobs` table holds it; `None` for no value (the
/// default of an optional knob, which a table cannot hold).
fn knob_toml(v: &KnobValue) -> Option<toml::Value> {
    Some(match v {
        KnobValue::Bool(b) => toml::Value::Boolean(*b),
        KnobValue::Int(i) => toml::Value::Integer(*i),
        KnobValue::Float(f) => toml::Value::Float(*f),
        KnobValue::Str(s) => toml::Value::String(s.clone()),
        KnobValue::List(l) => {
            toml::Value::Array(l.iter().cloned().map(toml::Value::String).collect())
        }
        KnobValue::Map(m) => toml::Value::Table(
            m.iter()
                .map(|(k, x)| (k.clone(), toml::Value::String(x.clone())))
                .collect(),
        ),
        KnobValue::Unset => return None,
    })
}

/// The TOML form of a script value given as a knob value. The knob checks of a flow refuse
/// what is no knob value: null becomes an empty table, which names no knob value.
fn value_toml(v: &Value) -> toml::Value {
    match v {
        Value::Null => toml::Value::Table(toml::Table::new()),
        Value::Bool(b) => toml::Value::Boolean(*b),
        Value::Int(i) => toml::Value::Integer(*i),
        Value::Float(f) => toml::Value::Float(*f),
        Value::Str(s) => toml::Value::String(s.clone()),
        Value::List(l) => toml::Value::Array(l.iter().map(value_toml).collect()),
        Value::Map(m) => {
            toml::Value::Table(m.iter().map(|(k, x)| (k.clone(), value_toml(x))).collect())
        }
    }
}

/// Runs a script with `front_end`: [`ScriptRun::open`], [`FrontEnd::run`] and
/// [`ScriptRun::finish`].
///
/// # Errors
/// The errors of [`ScriptRun::open`] and [`ScriptRun::finish`]. An error of the script is no
/// error here: it is in the report.
pub fn execute_script(
    reg: Arc<Registry>,
    inv: ScriptInvocation,
    front_end: &mut dyn FrontEnd,
    extra: Vec<Box<dyn Sink>>,
    live: Vec<Arc<dyn StreamListener>>,
    cancel: CancelHandle,
) -> Result<ScriptReport, Diagnostic> {
    execute_script_with(reg, inv, front_end, extra, live, cancel, |_| {})
}

/// [`execute_script`] that hands the writer of `stream.jsonl` (none without a run directory)
/// to `opened` once the run is open and before the script starts, so the caller can add the
/// live samples of the running step to it, as for a flow.
///
/// # Errors
/// As [`execute_script`].
pub fn execute_script_with(
    reg: Arc<Registry>,
    inv: ScriptInvocation,
    front_end: &mut dyn FrontEnd,
    extra: Vec<Box<dyn Sink>>,
    live: Vec<Arc<dyn StreamListener>>,
    cancel: CancelHandle,
    opened: impl FnOnce(Option<Arc<StreamWriter>>),
) -> Result<ScriptReport, Diagnostic> {
    let (run, writer) = ScriptRun::open(reg, inv, front_end.info(), extra, live, cancel)?;
    opened(writer);
    let (run, result) = front_end.run(run);
    run.finish(result)
}
