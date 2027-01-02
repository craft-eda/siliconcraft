//! The interpreter of a UPF read: the host state the commands share, the way errors are kept,
//! the run of one file command by command, and the end of a read.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;

use craft_api::diag::{Code, Diagnostic};
use craft_core::hier_name::HierPath;
use craft_format::{ReadResult, Span};
use craft_tclcore::{
    Core, Exception, HostCommand, Interp, Limits, MoltResult, ResultCode, Sandbox, TclError,
    TclLimitError, Value, run_on_stack,
};

use crate::cmd::COMMANDS;
use crate::cmd::cell::CellIndex; // Task 6a
use crate::cmd::domain::DomainIndex;
use crate::cmd::power_model::PowerModelIndex;
use crate::cmd::state::StateIndex;
use crate::cmd::strategy::StrategyIndex; // Task 6a
use crate::cmd::supply::SupplyIndex;
use crate::cmd::switch::SwitchIndex;
use crate::codes::{
    UPF0001, UPF0004, UPF0005, UPF0006, UPF0007, UPF0008, UPF0015, UPF0025, UPF0026,
};
use crate::find::{Index, Made, Overlay, Patterns, Search};
use crate::load::{FileError, Files};
use crate::model::{CommandKind, Model, Recorded};
use crate::scope::Scope;
use crate::split;
use crate::view::DesignView;

/// The most diagnostics a read keeps; the rest are counted ([`UPF0025`]).
pub const MAX_DIAGS: usize = 1000;

/// The interpreter type of the host commands.
pub(crate) type I = Interp<Core<Host>>;

/// One kept diagnostic.
pub(crate) struct Entry {
    pub diag: Diagnostic,
    /// For an error raised by a command or the dispatch: the diagnostic that says the file
    /// caught it, used when the error is not the one that ended the read.
    pub caught: Option<Diagnostic>,
    /// For an error of the dispatch: the message of its Tcl error, to tell it from a script
    /// that throws the same code.
    pub dispatch: Option<String>,
}

/// The place of the top-level command that runs now.
#[derive(Clone, Copy, Default)]
pub(crate) struct Where {
    /// Index into `model.files`.
    pub file: u32,
    pub line: u32,
    pub start: u32,
    pub end: u32,
}

/// The state the commands share.
pub(crate) struct Host {
    pub fs: Box<dyn Files>,
    pub view: Arc<dyn DesignView>,
    pub scope: Scope,
    pub model: Model,
    pub diags: Vec<Entry>,
    /// The index into `diags` of each error raised, in order.
    pub raised: Vec<usize>,
    pub dropped: u64,
    /// The place of the command that runs now.
    pub cmd: Where,
    /// The place of the command that ended a file with an error, before any outer file.
    pub fail: Option<Where>,
    /// The instances a file was loaded for with `-scope` (6.33).
    pub scoped: BTreeSet<HierPath>,
    /// What the supply commands made so far.
    pub supply: SupplyIndex,
    /// What the domain commands made so far.
    pub domains: DomainIndex,
    /// What the state commands made so far.
    pub states: StateIndex,
    // Task 6a
    /// What the strategy commands made so far.
    pub strategy: StrategyIndex,
    /// What the cell definition commands made so far.
    pub cells: CellIndex,
    /// What the switch commands made so far.
    pub switches: crate::cmd::switch::SwitchIndex,
    /// What the power model commands made so far.
    pub pmodels: crate::cmd::power_model::PowerModelIndex,
    /// The power model whose commands run now (6.9).
    pub applying: Option<String>,
    /// A query ran: only the commands of 11.1.1 are available now.
    pub phase5: bool,
    /// The ports and nets the file made, seen by later lookups (8.3.2 a).
    pub made: Made,
    /// The index of the design, built on the first `find_objects`.
    pub index: Option<Index>,
    /// The patterns `find_objects` compiled.
    pub patterns: Patterns,
    /// The threads of the index build; 0 is the global pool.
    pub threads: usize,
    pub load_depth: usize,
    /// The text of the top-level command the hidden command `sc_upf_run` runs, and what came
    /// of it (see `run_one`).
    pub pending: Option<Value>,
    pub outcome: Option<MoltResult>,
}

impl Host {
    fn new(fs: Box<dyn Files>, view: Arc<dyn DesignView>, threads: usize) -> Host {
        let scope = Scope::root(view.top_module());
        Host {
            fs,
            view,
            scope,
            model: Model::default(),
            diags: Vec::new(),
            raised: Vec::new(),
            dropped: 0,
            cmd: Where::default(),
            fail: None,
            scoped: BTreeSet::new(),
            supply: SupplyIndex::default(),
            domains: DomainIndex::default(),
            states: StateIndex::default(),
            // Task 6a
            strategy: StrategyIndex::default(),
            cells: CellIndex::default(),
            switches: SwitchIndex::default(),
            pmodels: PowerModelIndex::default(),
            applying: None,
            phase5: false,
            made: Made::default(),
            index: None,
            patterns: Patterns::default(),
            threads,
            load_depth: 0,
            pending: None,
            outcome: None,
        }
    }

    /// A diagnostic at the place `at`; line 0 is no place (a file named on the command line
    /// that could not be opened).
    pub fn diag_at(&self, at: Where, code: Code, message: &str) -> Diagnostic {
        if at.line == 0 {
            return Diagnostic::new(code, message);
        }
        let name = self
            .model
            .files
            .get(at.file as usize)
            .map_or_else(String::new, |p| p.display().to_string());
        Diagnostic::new(code, format!("line {} of {name}: {message}", at.line)).at(Span {
            start: at.start.into(),
            end: at.end.into(),
        }
        .loc(&name))
    }

    fn keep(&mut self, entry: Entry) -> Option<usize> {
        if self.diags.len() >= MAX_DIAGS {
            self.dropped += 1;
            return None;
        }
        self.diags.push(entry);
        Some(self.diags.len() - 1)
    }

    /// Keeps a note or a warning at the command that runs now.
    pub fn note(&mut self, code: Code, message: &str) {
        let diag = self.diag_at(self.cmd, code, message);
        self.keep(Entry {
            diag,
            caught: None,
            dispatch: None,
        });
    }

    /// Keeps an error at the command that runs now and gives its Tcl error.
    pub fn raise(&mut self, code: Code, message: &str) -> Exception {
        self.raise_from(code, message, None)
    }

    /// [`Host::raise`], for an error of the dispatch with the message of its Tcl error.
    fn raise_from(&mut self, code: Code, message: &str, dispatch: Option<&str>) -> Exception {
        self.raise_at(self.cmd, code, message, dispatch)
    }

    /// [`Host::raise`] at the place `at`.
    pub fn raise_at(
        &mut self,
        at: Where,
        code: Code,
        message: &str,
        dispatch: Option<&str>,
    ) -> Exception {
        let id = code.as_str().to_owned();
        let diag = self.diag_at(at, code, message);
        let caught = self.diag_at(
            at,
            UPF0004,
            &format!("the file caught the error {id} and went on; the read fails"),
        );
        let text = diag.message.clone();
        let n = self.raised.len();
        if let Some(i) = self.keep(Entry {
            diag,
            caught: Some(caught),
            dispatch: dispatch.map(str::to_owned),
        }) {
            self.raised.push(i);
        } else if self.raised.len() < MAX_DIAGS {
            self.raised.push(usize::MAX);
        }
        Exception::molt_err2(
            Value::from(vec![
                Value::from("UPF"),
                Value::from("ERR"),
                Value::from(n.to_string()),
            ]),
            Value::from(text),
        )
    }

    /// The lookup of the objects the file made, then the design.
    pub fn overlay(&self) -> Overlay<'_> {
        Overlay {
            view: self.view.as_ref(),
            made: &self.made,
        }
    }

    /// The search over the index of the design, which is built now if it is not yet.
    pub fn search(&mut self) -> Search<'_> {
        let view = self.view.as_ref();
        let threads = self.threads;
        let index = self
            .index
            .get_or_insert_with(|| Index::build(view, threads));
        Search {
            overlay: Overlay {
                view,
                made: &self.made,
            },
            index,
            examined: std::cell::Cell::new(0),
        }
    }

    /// Keeps a diagnostic of the read at the place `at`, after the commands ran; an error of it
    /// fails the read.
    pub fn report_at(&mut self, at: Where, code: Code, message: &str) {
        let diag = self.diag_at(at, code, message);
        let error = diag.severity() == craft_api::diag::Severity::Error;
        let kept = self.keep(Entry {
            diag,
            caught: None,
            dispatch: None,
        });
        if error {
            self.raised.push(kept.unwrap_or(usize::MAX));
        }
    }

    /// Records a command that checked out.
    pub fn record(&mut self, kind: CommandKind) {
        self.model.commands.push(Recorded {
            file: self.cmd.file,
            line: self.cmd.line,
            scope: self.scope.current.clone(),
            model: self.applying.clone(),
            kind,
        });
    }

    /// The index of `path` in `model.files`, added if it is new.
    pub fn file_index(&mut self, path: PathBuf) -> u32 {
        let i = self
            .model
            .files
            .iter()
            .position(|p| *p == path)
            .unwrap_or_else(|| {
                self.model.files.push(path);
                self.model.files.len() - 1
            });
        u32::try_from(i).unwrap_or(u32::MAX)
    }
}

/// The host of the interpreter `interp`.
pub(crate) fn host(interp: &mut I) -> &mut Host {
    &mut interp.context_mut().host
}

/// Keeps the refusals of the dispatch when they happen, also when the file catches them.
fn observe(host: &mut Host, err: &TclError) {
    let (code, message) = match err {
        TclError::Unknown { command } => (
            UPF0001,
            format!(
                "`{command}` is not a command of IEEE Std 1801-2018, a Tcl command of the sandbox or a procedure of the file"
            ),
        ),
        TclError::Refused { command } => (
            UPF0006,
            format!(
                "the Tcl command `{command}` is not available: it is a host service or not in the interpreter"
            ),
        ),
        TclError::Reserved { command } => (
            UPF0008,
            format!("`{command}` is a command of the reader, so a procedure cannot take its name"),
        ),
        TclError::Limit {
            kind: TclLimitError::Depth,
            message,
        } => (UPF0007, message.clone()),
        TclError::Limit { .. } | TclError::Script { .. } => return,
    };
    // The Tcl error the dispatch returns is its own; the entry is what the read reports.
    let _ = host.raise_from(code, &message, Some(&err.message()));
}

/// How one top-level command ended.
enum Ended {
    /// A `return` at the top of the file: the file ends.
    Return,
    /// An error.
    Error(Exception),
}

/// The name of the hidden command that runs the top-level command in `Host::pending`. The
/// interpreter turns a `return` or a `break` into a plain result at its outermost level, so
/// the command runs one level deeper, inside this host command, where the result codes stay.
pub(crate) const RUN: &str = "sc_upf_run";

/// The hidden command: runs `Host::pending` and keeps the result in `Host::outcome`. A script
/// that calls it by name gets the unknown-command error.
pub(crate) fn cmd_run(interp: &mut I, _: &[Value]) -> MoltResult {
    let Some(script) = host(interp).pending.take() else {
        let h = host(interp);
        return Err(h.raise(
            UPF0001,
            &format!("`{RUN}` is not a command of IEEE Std 1801-2018, a Tcl command of the sandbox or a procedure of the file"),
        ));
    };
    let r = interp.eval_value(&script);
    host(interp).outcome = Some(r);
    Ok(Value::empty())
}

fn run_one(interp: &mut I, text: &str) -> Result<(), Ended> {
    let h = host(interp);
    h.pending = Some(Value::from(text));
    h.outcome = None;
    // A panic of the interpreter on odd text (an unterminated quote in a list, for one) must
    // not take the caller down: it ends the command with an error. The Tcl `catch` does not
    // see a panic, so the file cannot step over it.
    let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| interp.eval(RUN)))
        .unwrap_or_else(|_| {
            Err(Exception::molt_err(Value::from(
                "the interpreter failed on this command",
            )))
        });
    let outcome = host(interp).outcome.take();
    if let Err(ex) = ran {
        return Err(Ended::Error(ex));
    }
    let loose = |word: &str| {
        Ended::Error(Exception::molt_err(Value::from(
            format!("invoked \"{word}\" outside of a loop").as_str(),
        )))
    };
    match outcome {
        Some(Ok(_)) => Ok(()),
        Some(Err(ex)) => match ex.code() {
            ResultCode::Error => Err(Ended::Error(ex)),
            ResultCode::Return => match ex.next_code() {
                ResultCode::Okay => Err(Ended::Return),
                ResultCode::Error => Err(Ended::Error(Exception::molt_err(ex.value()))),
                ResultCode::Break => Err(loose("break")),
                ResultCode::Continue => Err(loose("continue")),
                _ => Err(Ended::Error(Exception::molt_err(Value::from(
                    "unexpected result code",
                )))),
            },
            ResultCode::Break => Err(loose("break")),
            ResultCode::Continue => Err(loose("continue")),
            _ => Err(Ended::Error(Exception::molt_err(Value::from(
                "unexpected result code",
            )))),
        },
        None => Err(Ended::Error(Exception::molt_err(Value::from(
            "the command did not run",
        )))),
    }
}

/// The Tcl error `ex` as a read error: one a command or the dispatch kept stays; any other
/// (a Tcl error of the file, a limit of the interpreter itself) is kept now at the place of
/// the command that failed, so a file that catches the failure of a loaded file still fails.
pub(crate) fn typed_error(interp: &mut I, ex: Exception) -> Exception {
    let err = TclError::of(&ex);
    let h = host(interp);
    let ours = match &err {
        TclError::Script { code, message, .. } => {
            let n = (code.len() == 3 && code[0] == "UPF" && code[1] == "ERR")
                .then(|| code[2].parse::<usize>().ok())
                .flatten();
            n.and_then(|n| h.raised.get(n))
                .and_then(|&i| h.diags.get(i))
                .is_some_and(|e| e.diag.message == *message)
        }
        TclError::Unknown { .. } | TclError::Refused { .. } | TclError::Reserved { .. } => {
            let msg = err.message();
            h.diags.iter().any(|e| e.dispatch.as_deref() == Some(&msg))
        }
        TclError::Limit { kind, .. } => *kind == TclLimitError::Depth,
    };
    if ours {
        return ex;
    }
    let (code, msg) = match &err {
        TclError::Limit { message, .. } => (UPF0007, message.clone()),
        other => (UPF0005, other.message()),
    };
    let at = h.fail.unwrap_or(h.cmd);
    h.raise_at(at, code, &msg, None)
}

/// Runs the text of file `file` command by command, as the files of `load_upf` and the files of
/// the read run. A `return` at the top ends the file. On an error the place of the command is
/// kept for the diagnostic of the error the file does not catch.
pub(crate) fn run_text(interp: &mut I, file: u32, text: &str) -> Result<(), Exception> {
    let saved = host(interp).cmd;
    let mut result = Ok(());
    for c in split::commands(text) {
        host(interp).cmd = Where {
            file,
            line: c.line,
            start: u32::try_from(c.start).unwrap_or(u32::MAX),
            end: u32::try_from(c.end).unwrap_or(u32::MAX),
        };
        host(interp).pmodels.direct =
            crate::cmd::power_model::first_word(&text[c.start..c.end]) == "begin_power_model";
        // The commands of a legacy power model are collected, not run (6.11, 6.30).
        if let Some(r) = crate::cmd::power_model::collect(host(interp), &text[c.start..c.end]) {
            if let Some(ex) = r {
                let h = host(interp);
                if h.fail.is_none() {
                    h.fail = Some(h.cmd);
                }
                result = Err(ex);
                break;
            }
            continue;
        }
        match run_one(interp, &text[c.start..c.end]) {
            Ok(()) => host(interp).fail = None,
            Err(Ended::Return) => break,
            Err(Ended::Error(ex)) => {
                let h = host(interp);
                if h.fail.is_none() {
                    h.fail = Some(h.cmd);
                }
                result = Err(ex);
                break;
            }
        }
    }
    if result.is_ok()
        && let Some(ex) = crate::cmd::power_model::unended(host(interp), file)
    {
        let h = host(interp);
        if h.fail.is_none() {
            h.fail = Some(h.cmd);
        }
        result = Err(ex);
    }
    host(interp).cmd = saved;
    result
}

/// Opens `name` through the caller's resolver and gives the path and the text, or the Tcl
/// error of the failure.
#[allow(
    clippy::needless_pass_by_value,
    reason = "the caller hands over the value"
)]
pub(crate) fn open(
    interp: &mut I,
    from: Option<PathBuf>,
    name: &str,
) -> Result<(PathBuf, Arc<str>), Exception> {
    let h = host(interp);
    let opened = h.fs.open(from.as_deref(), name);
    match opened {
        Ok((path, text)) => {
            if craft_format::check_len(text.as_bytes(), name).is_err() {
                let msg = format!("`{}` is longer than 4 GiB", path.display());
                return Err(h.raise(UPF0015, &msg));
            }
            Ok((path, text))
        }
        Err(FileError::Refused(why)) => Err(h.raise(
            crate::codes::UPF0013,
            &format!("`{name}` is outside the folders that may hold UPF files: {why}"),
        )),
        Err(FileError::NotFound(why)) => Err(h.raise(
            crate::codes::UPF0014,
            &format!("`{name}` was not found: {why}"),
        )),
        Err(FileError::Unreadable(why)) => {
            Err(h.raise(UPF0015, &format!("`{name}` cannot be read: {why}")))
        }
    }
}

/// Runs `files` in one interpreter, in order, each from the design top instance.
pub(crate) fn execute(
    files: &[PathBuf],
    fs: Box<dyn Files>,
    view: Arc<dyn DesignView>,
    limits: Limits,
    threads: usize,
) -> ReadResult<Model> {
    execute_with(COMMANDS, files, fs, view, limits, threads)
}

/// [`execute`] with the table of commands given (a test adds a command to it).
fn execute_with(
    commands: &'static [HostCommand<Host>],
    files: &[PathBuf],
    fs: Box<dyn Files>,
    view: Arc<dyn DesignView>,
    limits: Limits,
    threads: usize,
) -> ReadResult<Model> {
    let mut sb = Sandbox::with_observer(
        Host::new(fs, view, threads),
        commands,
        limits,
        Some(observe),
    );
    let mut failure: Option<TclError> = None;
    for path in files {
        let name = path.to_string_lossy().into_owned();
        let interp = sb.interp_mut();
        {
            let h = host(interp);
            h.scope = Scope::root(h.view.top_module());
        }
        let opened = open(interp, None, &name);
        let ran = match opened {
            Ok((p, text)) => {
                let id = host(interp).file_index(p);
                run_text(interp, id, &text)
            }
            Err(ex) => Err(ex),
        };
        if let Err(ex) = ran {
            failure = Some(TclError::of(&ex));
            break;
        }
    }
    let mut host = sb.into_host();
    if failure.is_none() {
        crate::cmd::domain::check_domains(&mut host);
        crate::cmd::state::record_psts(&mut host);
        // Task 6a
        crate::cmd::strategy::check_strategies(&mut host);
    }
    finish(host, failure)
}

/// The result of a read: the model if nothing failed, else every diagnostic, in the order they
/// were kept, each error the file caught followed by a diagnostic that says so.
#[allow(
    clippy::needless_pass_by_value,
    reason = "the caller hands over the value"
)]
fn finish(mut host: Host, failure: Option<TclError>) -> ReadResult<Model> {
    // The error that ended the read is one the dispatch or a command kept, or a Tcl error.
    let mut aborting: Option<usize> = None;
    let mut extra: Option<Diagnostic> = None;
    let at = host.fail.unwrap_or(host.cmd);
    if let Some(err) = &failure {
        match err {
            TclError::Script { code, message, .. } => {
                let n = (code.len() == 3 && code[0] == "UPF" && code[1] == "ERR")
                    .then(|| code[2].parse::<usize>().ok())
                    .flatten();
                // An error a command raised carries its index and its message; a script
                // that throws the same code is a plain error.
                match n.and_then(|n| host.raised.get(n)).copied() {
                    Some(i)
                        if host
                            .diags
                            .get(i)
                            .is_some_and(|e| e.diag.message == *message) =>
                    {
                        aborting = Some(i);
                    }
                    _ => extra = Some(host.diag_at(at, UPF0005, message)),
                }
            }
            TclError::Limit { kind, message } if *kind != TclLimitError::Depth => {
                extra = Some(host.diag_at(at, UPF0007, message));
            }
            other => {
                // The dispatch kept the refusal when it happened, with the message of its
                // Tcl error; a script that throws the same code has no such entry.
                let msg = other.message();
                let found = host.raised.iter().rev().copied().find(|&i| {
                    host.diags
                        .get(i)
                        .is_some_and(|e| e.dispatch.as_deref() == Some(&msg))
                });
                match found {
                    Some(i) => aborting = Some(i),
                    None => extra = Some(host.diag_at(at, UPF0005, &msg)),
                }
            }
        }
    }
    let failed = failure.is_some() || !host.raised.is_empty();
    let mut out: Vec<Diagnostic> = Vec::with_capacity(host.diags.len() + 2);
    for (i, e) in host.diags.drain(..).enumerate() {
        out.push(e.diag);
        if let Some(c) = e.caught
            && aborting != Some(i)
        {
            out.push(c);
        }
    }
    out.extend(extra);
    if host.dropped > 0 {
        out.push(Diagnostic::new(
            UPF0025,
            format!(
                "{} more diagnostics were not kept after the first {MAX_DIAGS}",
                host.dropped
            ),
        ));
        return Err(out);
    }
    if failed {
        return Err(out);
    }
    Ok((host.model, out))
}

/// Runs the read on a thread with the stack of the limits.
pub(crate) fn run_on_thread(
    files: &[PathBuf],
    fs: Box<dyn Files>,
    view: Arc<dyn DesignView>,
    limits: Limits,
    threads: usize,
) -> ReadResult<Model> {
    match run_on_stack(limits.stack_bytes, move || {
        execute(files, fs, view, limits, threads)
    }) {
        Ok(r) => r,
        Err(e) => Err(vec![Diagnostic::new(
            UPF0026,
            format!("the thread of the interpreter could not start: {e}"),
        )]),
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    struct One(Arc<str>);

    impl Files for One {
        fn open(&mut self, _: Option<&Path>, name: &str) -> Result<(PathBuf, Arc<str>), FileError> {
            Ok((PathBuf::from(name), self.0.clone()))
        }
    }

    #[allow(clippy::panic)]
    fn panics(_: &mut I, _: &[Value]) -> MoltResult {
        panic!("a command that panics, for the test of the guard")
    }

    /// A read of `text` with the command `test_panic` added to the table.
    fn read_with_panic(text: &str) -> Vec<(String, bool)> {
        let mut table: Vec<HostCommand<Host>> = COMMANDS
            .iter()
            .map(|c| HostCommand {
                name: c.name,
                run: c.run,
            })
            .collect();
        table.push(HostCommand {
            name: "test_panic",
            run: panics,
        });
        let table: &'static [HostCommand<Host>] = Box::leak(table.into_boxed_slice());
        let r = execute_with(
            table,
            &[PathBuf::from("/t.upf")],
            Box::new(One(Arc::from(text))),
            Arc::new(crate::view::EmptyView::new("top")),
            Limits::default(),
            1,
        );
        match r {
            Ok(_) => Vec::new(),
            Err(d) => d
                .iter()
                .map(|d| (d.code().as_str().to_owned(), d.message.contains("failed")))
                .collect(),
        }
    }

    #[test]
    fn a_panic_in_a_command_fails_the_read_and_the_file_cannot_catch_it() {
        let d = read_with_panic("test_panic\n");
        assert_eq!(d.len(), 1, "{d:?}");
        assert_eq!(d[0].0, "UPF0005");
        assert!(d[0].1);
        // A catch in the file does not see the panic: the read still ends there, and the
        // command after the catch does not run.
        let d = read_with_panic("catch { test_panic }\nset_scope nosuch\n");
        assert_eq!(d.len(), 1, "{d:?}");
        assert_eq!(d[0].0, "UPF0005");
    }
}
