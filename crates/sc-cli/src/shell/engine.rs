//! The state of a shell session and the execution of one line. No terminal code.
//!
//! Every line that runs a registry command becomes one step of a growing flow (`s1`, `s2`,
//! ...), and runs through the same [`Session`] and checks as `sc flow run`: the same
//! contracts, knobs, hashes and diagnostics. The flow is what `save` writes, so a saved
//! file replays to the same step hashes. `undo` and `redo` move a step between the flow and
//! a stack; the design of any step is its checkpoint in the store of the session.
//!
//! The shell is display only: it writes no run directory of the user and no event log, and
//! nothing it prints is a deterministic output. The checkpoints of the session are in a
//! temporary folder (`root`) that is removed when the engine is dropped, and by the signal
//! thread (`signals.rs`) on SIGTERM and SIGHUP. At most [`MAX_LINES`] lines are kept, so
//! the folder holds at most that many checkpoints.

use std::fmt::Write as _;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use sc_api::diag::Diagnostic;
use sc_app::codes::{
    CODE_UNKNOWN, HELP_TOPIC_UNKNOWN, SHELL_KNOB_NOT_SET, SHELL_LINE, SHELL_LINE_LIMIT,
    SHELL_NOTHING_TO_REDO, SHELL_NOTHING_TO_SAVE, SHELL_NOTHING_TO_UNDO, SHELL_SAVE_EXISTS,
};
use sc_app::flow::{Flow, Step, StepPath};
use sc_app::prepare::RunOptions;
use sc_app::resolve::resolve;
use sc_app::rundir::RunDir;
use sc_app::session::{CancelHandle, Session};
use sc_app::sink::Sink;
use sc_app::sink::terminal::TerminalSink;
use sc_app::store::CheckpointStore;
use sc_app::{BuildId, Registry};
use sc_worker::Workers;

use super::catalog::Catalog;
use super::line::{BUILTINS, Line, parse};
use crate::Io;

/// The most lines a session keeps. Each line that changes the design keeps a full checkpoint
/// in the temporary folder, so this bounds the disk use at this many designs.
pub(crate) const MAX_LINES: usize = 200;

/// What the loop does after a line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Control {
    Continue,
    Quit,
}

pub(crate) struct Engine {
    reg: Arc<Registry>,
    cat: Arc<Catalog>,
    build: BuildId,
    workers: Workers,
    session: Session,
    /// The lines that ran, as the steps of a flow.
    steps: Vec<Step>,
    /// The lines that `undo` took back, the next one to redo last.
    undone: Vec<Step>,
    /// Knobs set with `set`; every new step carries them.
    staged: toml::Table,
    /// Cancels the running command (SIGINT).
    cancel: CancelHandle,
    /// True while a command runs, so SIGINT cancels it instead of being ignored.
    running: Arc<AtomicBool>,
    /// The folder of the store and the scratch folders; removed when dropped.
    root: tempfile::TempDir,
}

impl Engine {
    /// A session with an empty design.
    ///
    /// # Errors
    /// `IO0002` if the store of the session cannot be created.
    pub(crate) fn new(
        reg: Registry,
        build: BuildId,
        workers: Workers,
    ) -> Result<Engine, Diagnostic> {
        let cat = Arc::new(Catalog::new(&reg, &build));
        let reg = Arc::new(reg);
        let root = tempfile::tempdir().map_err(|e| {
            Diagnostic::new(
                sc_io::IO0002,
                format!("cannot create the folder of the session: {e}"),
            )
        })?;
        let run = RunDir::create(&root.path().join("run"))?;
        let cancel = CancelHandle::default();
        let session = Session::new(Arc::clone(&reg), build.clone(), &workers)?
            .with_store(Box::new(CheckpointStore::new(
                &run, None, &build, &workers, false,
            )))
            .with_work_dir(run.work())
            .with_cancel(cancel.clone());
        Ok(Engine {
            reg,
            cat,
            build,
            workers,
            session,
            steps: Vec::new(),
            undone: Vec::new(),
            staged: toml::Table::new(),
            cancel,
            running: Arc::new(AtomicBool::new(false)),
            root,
        })
    }

    /// The temporary folder of the session.
    pub(crate) fn root(&self) -> PathBuf {
        self.root.path().to_path_buf()
    }

    pub(crate) fn cancel_handle(&self) -> CancelHandle {
        self.cancel.clone()
    }

    pub(crate) fn running_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.running)
    }

    pub(crate) fn catalog(&self) -> Arc<Catalog> {
        Arc::clone(&self.cat)
    }

    /// How many lines ran and are not undone.
    pub(crate) fn len(&self) -> usize {
        self.steps.len()
    }

    /// The flow of the lines that ran.
    pub(crate) fn flow(&self) -> Flow {
        Flow {
            knobs: toml::Table::new(),
            steps: self.steps.clone(),
        }
    }

    /// The options of a run of the last step only.
    fn options(&self, only: &str) -> RunOptions {
        RunOptions {
            from: Some(only.to_owned()),
            to: Some(only.to_owned()),
            set: Vec::new(),
            hermetic: false,
            python: false,
            build: self.build.clone(),
            workers: self.workers.clone(),
        }
    }

    /// Runs one line. Output goes to `io.out`, diagnostics to `io.err`.
    pub(crate) fn exec(&mut self, line: &str, io: &mut Io) -> Control {
        let parsed = match parse(&self.cat, line) {
            Ok(l) => l,
            Err(e) => {
                io.print(Diagnostic::new(SHELL_LINE, e.0));
                return Control::Continue;
            }
        };
        match parsed {
            Line::Empty => {}
            Line::Quit => return Control::Quit,
            Line::Text(t) => show(io, &t),
            Line::Help(words) => self.help(&words, io),
            Line::Commands(prefix) => {
                let p = prefix.unwrap_or_default();
                let mut t = String::new();
                for c in self.cat.cmds().filter(|c| c.id.starts_with(&p)) {
                    let _ = writeln!(t, "{:<28} {}", c.id, c.summary);
                }
                show(io, &t);
            }
            Line::Knobs(prefix) => self.knobs(&prefix.unwrap_or_default(), io),
            Line::Set { name, text } => self.set(&name, &text, io),
            Line::Unset(name) => {
                if self.staged.remove(&name).is_none() {
                    io.print(Diagnostic::new(
                        SHELL_KNOB_NOT_SET,
                        format!("knob `{name}` is not set in this shell"),
                    ));
                }
            }
            Line::Log => show(io, &self.log()),
            Line::Undo => self.undo(io),
            Line::Redo => self.redo(io),
            Line::Save(file) => self.save(&file, io),
            Line::Explain(code) => self.explain(&code, io),
            Line::Run { id, params } => self.run(&id, params, io),
        }
        Control::Continue
    }

    fn help(&self, words: &[String], io: &mut Io) {
        let Some(first) = words.first() else {
            let mut t = String::from("Built-ins:\n");
            for (_, usage, summary) in BUILTINS {
                let _ = writeln!(t, "  {usage:<22} {summary}");
            }
            t.push_str(
                "\nAny registry command runs as `db.stats` or `db stats`, with the options \
                 of `sc <command>`. Tab completes; `help <command>` shows the full help of a \
                 command and `help knob <name>` that of a knob, as `sc help` does.\n",
            );
            show(io, &t);
            return;
        };
        if let ([name], Some((_, usage, summary))) =
            (words, BUILTINS.iter().find(|(n, _, _)| n == first))
        {
            let _ = name;
            show(io, &format!("{usage}\n  {summary}\n"));
        } else if let Some(h) = self.cat.topic_help(words) {
            show(io, &h);
        } else {
            io.print(Diagnostic::new(
                HELP_TOPIC_UNKNOWN,
                format!(
                    "`{}` is not a command, a knob or a built-in; `help` lists the built-ins, \
                     `commands` the commands and `knobs` the knobs",
                    words.join(" ")
                ),
            ));
        }
    }

    fn knobs(&self, prefix: &str, io: &mut Io) {
        let mut t = String::new();
        for k in self
            .cat
            .knobs()
            .iter()
            .filter(|k| k.name.starts_with(prefix))
        {
            let set = self
                .staged
                .get(&k.name)
                .map_or_else(String::new, |v| format!("  [set: {v}]"));
            let _ = writeln!(t, "{} = {}{set}\n    {}", k.name, k.default, k.doc);
        }
        show(io, &t);
    }

    /// Checks a knob like `--set` does, and keeps it for the lines that follow.
    fn set(&mut self, name: &str, text: &str, io: &mut Io) {
        let value = match toml::from_str::<toml::Table>(&format!("v = {text}")) {
            Ok(mut t) if t.len() == 1 => t
                .remove("v")
                .unwrap_or_else(|| toml::Value::String(text.trim().to_owned())),
            _ => toml::Value::String(text.trim().to_owned()),
        };
        let mut one = toml::Table::new();
        one.insert(name.to_owned(), value.clone());
        let at_flow = Flow {
            knobs: one.clone(),
            steps: Vec::new(),
        };
        if let Err(d) = resolve(&self.reg, &at_flow, &[]) {
            io.print(d);
            return;
        }
        // A run-scoped knob is fine in a flow table but not in a step table.
        let Ok(path) = StepPath::parse("probe") else {
            return;
        };
        let probe = Step {
            path,
            command: "db.stats".to_owned(),
            params: serde_json::Value::Null,
            knobs: one,
            enabled: true,
            input: None,
            pre: Vec::new(),
            post: Vec::new(),
        };
        let in_step = Flow {
            knobs: toml::Table::new(),
            steps: vec![probe],
        };
        if let Err(d) = resolve(&self.reg, &in_step, &[])
            && d.code().as_str() == "APP0205"
        {
            io.print(d);
            return;
        }
        self.staged.insert(name.to_owned(), value);
    }

    fn log(&self) -> String {
        let mut t = String::new();
        for s in &self.steps {
            let params = serde_json::to_string(&s.params).unwrap_or_default();
            let knobs = if s.knobs.is_empty() {
                String::new()
            } else {
                format!("  knobs {}", toml::Value::Table(s.knobs.clone()))
            };
            let _ = writeln!(t, "{:<5}{} {params}{knobs}", s.path.as_str(), s.command);
        }
        if !self.undone.is_empty() {
            let _ = writeln!(t, "({} undone)", self.undone.len());
        }
        t
    }

    fn undo(&mut self, io: &mut Io) {
        match self.steps.pop() {
            Some(s) => {
                show(io, &format!("undone {}: {}\n", s.path.as_str(), s.command));
                self.undone.push(s);
            }
            None => io.print(Diagnostic::new(
                SHELL_NOTHING_TO_UNDO,
                "no line to undo: no line has run, or all are undone",
            )),
        }
    }

    fn redo(&mut self, io: &mut Io) {
        match self.undone.pop() {
            Some(s) => {
                show(io, &format!("redone {}: {}\n", s.path.as_str(), s.command));
                self.steps.push(s);
            }
            None => io.print(Diagnostic::new(
                SHELL_NOTHING_TO_REDO,
                "no line to redo: nothing was undone, or a new line ran after the undo",
            )),
        }
    }

    fn save(&self, file: &str, io: &mut Io) {
        if self.steps.is_empty() {
            io.print(Diagnostic::new(
                SHELL_NOTHING_TO_SAVE,
                "nothing to save: no line has run",
            ));
            return;
        }
        let text = match self.flow().to_toml() {
            Ok(t) => t,
            Err(d) => return io.print(d),
        };
        match write_new(Path::new(file), &text) {
            Ok(()) => show(
                io,
                &format!("saved {} step(s) to {file}\n", self.steps.len()),
            ),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                io.print(Diagnostic::new(
                    SHELL_SAVE_EXISTS,
                    format!("`{file}` exists; `save` does not replace a file"),
                ));
            }
            Err(e) => io.print(Diagnostic::new(
                sc_io::IO0002,
                format!("cannot write `{file}`: {e}"),
            )),
        }
    }

    fn explain(&self, code: &str, io: &mut Io) {
        match self.reg.code(code) {
            Some(info) => show(
                io,
                &format!("{code}: {}\n\n{}\n", info.summary, info.explanation),
            ),
            None => io.print(Diagnostic::new(
                CODE_UNKNOWN,
                format!("unknown diagnostic code `{code}`"),
            )),
        }
    }

    /// Appends the line as a step and runs it on the design of the step before. A step that
    /// fails is dropped again, so the flow holds only steps that ran.
    fn run(&mut self, id: &str, params: serde_json::Value, io: &mut Io) {
        if self.steps.len() >= MAX_LINES {
            io.print(Diagnostic::new(
                SHELL_LINE_LIMIT,
                format!(
                    "the session holds {MAX_LINES} lines, the most it keeps; `save` them and \
                     start a new shell"
                ),
            ));
            return;
        }
        let Ok(path) = StepPath::parse(&format!("s{}", self.steps.len() + 1)) else {
            return;
        };
        let mut params = params;
        if let Some(c) = self.reg.command(id) {
            let meta = c.meta();
            absolutize(&mut params, meta.inputs.iter().chain(meta.outputs));
        }
        let name = path.as_str().to_owned();
        let step = Step {
            path,
            command: id.to_owned(),
            params,
            knobs: self.staged.clone(),
            enabled: true,
            input: self.steps.len().checked_sub(1),
            pre: Vec::new(),
            post: Vec::new(),
        };
        self.steps.push(step);
        let flow = self.flow();
        let mut sinks: Vec<Box<dyn Sink>> = vec![Box::new(TerminalSink::new(
            Box::new(io.err.clone()),
            io.color,
        ))];
        self.cancel.clear();
        self.running.store(true, Ordering::SeqCst);
        let result = self
            .session
            .run_flow(&flow, &self.options(&name), &mut sinks);
        self.running.store(false, Ordering::SeqCst);
        self.cancel.clear();
        match result {
            Ok(report) if report.ok => {
                self.undone.clear();
                if let Some((_, value)) = report.outputs.last()
                    && let Ok(pretty) = serde_json::to_string_pretty(value)
                {
                    show(io, &format!("{pretty}\n"));
                }
            }
            Ok(_) => {
                self.steps.pop();
            }
            Err(d) => {
                self.steps.pop();
                io.print(d);
            }
        }
    }
}

/// Makes the file names in the params at `paths` (the `inputs` and `outputs` of the command
/// meta, as field paths) absolute, so the lines and a saved flow mean the same from any
/// directory. A path that exists is canonicalised; one that does not is made absolute with
/// its folder canonicalised when that exists.
pub(crate) fn absolutize<'a>(
    params: &mut serde_json::Value,
    paths: impl Iterator<Item = &'a &'a str>,
) {
    for p in paths {
        let segs: Vec<&str> = p.split('.').collect();
        walk(params, &segs, &mut |s| {
            if let Some(abs) = absolute(s) {
                *s = abs;
            }
        });
    }
}

fn walk(v: &mut serde_json::Value, segs: &[&str], f: &mut dyn FnMut(&mut String)) {
    use serde_json::Value;
    let Some((first, rest)) = segs.split_first() else {
        return;
    };
    let (name, each) = first
        .strip_suffix("[]")
        .map_or((*first, false), |n| (n, true));
    let Some(child) = v.get_mut(name) else {
        return;
    };
    if !rest.is_empty() {
        match child {
            Value::Array(items) if each => {
                for item in items {
                    walk(item, rest, f);
                }
            }
            other => walk(other, rest, f),
        }
        return;
    }
    match child {
        Value::String(s) => f(s),
        Value::Array(items) => {
            for item in items {
                if let Value::String(s) = item {
                    f(s);
                }
            }
        }
        _ => {}
    }
}

fn absolute(s: &str) -> Option<String> {
    if s.is_empty() {
        return None;
    }
    let p = Path::new(s);
    let full = std::fs::canonicalize(p).ok().or_else(|| {
        let dir = p
            .parent()
            .filter(|d| !d.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let name = p.file_name()?;
        std::fs::canonicalize(dir).ok().map(|d| d.join(name))
    });
    full.or_else(|| std::path::absolute(p).ok())?
        .to_str()
        .map(str::to_owned)
}

/// Writes `text` to a new file `path`: to a temporary file in the same folder first, then
/// linked into place, so a reader never sees half a file and an existing file is never
/// replaced (`AlreadyExists`).
fn write_new(path: &Path, text: &str) -> std::io::Result<()> {
    let dir = path
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(text.as_bytes())?;
    tmp.flush()?;
    tmp.as_file().sync_all()?;
    tmp.persist_noclobber(path).map(drop).map_err(|e| e.error)
}

fn show(io: &mut Io, text: &str) {
    // A failed write to standard output is reported by `write_out` itself.
    let _ = io.write_out(text.as_bytes());
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Mutex;

    use sc_app::config::config_lock;
    use sc_app::prepare::prepare;

    use super::*;
    use crate::Shared;

    /// A writer whose bytes the test can take.
    #[derive(Clone, Default)]
    struct Buf(Arc<Mutex<Vec<u8>>>);

    impl Write for Buf {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl Buf {
        fn take(&self) -> String {
            let bytes = std::mem::take(&mut *self.0.lock().unwrap());
            String::from_utf8(bytes).unwrap()
        }
    }

    fn build() -> BuildId {
        BuildId::from_parts("0.0.0", Some("0123456789ab"), false)
    }

    struct Rig {
        eng: Engine,
        out: Buf,
        err: Buf,
        io: Io,
        dir: tempfile::TempDir,
    }

    impl Rig {
        fn new() -> Rig {
            let (out, err) = (Buf::default(), Buf::default());
            let io = Io {
                out: Box::new(out.clone()),
                err: Shared(Arc::new(Mutex::new(Box::new(err.clone())))),
                color: false,
            };
            let reg = Registry::standard(&build()).unwrap();
            Rig {
                eng: Engine::new(reg, build(), Workers::default()).unwrap(),
                out,
                err,
                io,
                dir: tempfile::tempdir().unwrap(),
            }
        }

        /// Runs a line and returns what it wrote to standard output and to standard error.
        fn run(&mut self, line: &str) -> (String, String) {
            let c = self.eng.exec(line, &mut self.io);
            assert_eq!(c, Control::Continue, "{line}");
            (self.out.take(), self.err.take())
        }

        fn path(&self, name: &str) -> String {
            self.dir.path().join(name).to_str().unwrap().to_owned()
        }

        /// The line that reads the tiny Bookshelf design.
        fn read_line(&self) -> String {
            let d = Path::new(env!("CARGO_MANIFEST_DIR")).join("../sc-io/testdata/bookshelf/tiny");
            let f = |e: &str| d.join(format!("tiny.{e}")).to_str().unwrap().to_owned();
            format!(
                "io.read_bookshelf --nodes {} --nets {} --pl {} --scl {} --sclib {}",
                f("nodes"),
                f("nets"),
                f("pl"),
                f("scl"),
                self.path("tiny.sclib")
            )
        }

        /// The step hashes of a flow, from `prepare` and the lock file code.
        fn hashes(&self, flow: &Flow) -> serde_json::Value {
            let opts = RunOptions {
                from: None,
                to: None,
                set: Vec::new(),
                hermetic: false,
                python: false,
                build: build(),
                workers: Workers::default(),
            };
            let p = prepare(&self.eng.reg, flow, &opts).unwrap();
            let lock = config_lock(
                &self.eng.reg,
                flow,
                &p.steps,
                &p.res,
                &p.hashes,
                &p.identity,
            )
            .unwrap();
            let v = serde_json::to_value(lock).unwrap();
            let steps = v["steps"].as_object().unwrap();
            steps
                .iter()
                .map(|(k, s)| (k.clone(), s["hash"].clone()))
                .collect::<serde_json::Map<_, _>>()
                .into()
        }
    }

    #[test]
    fn lines_run_as_steps_and_print_the_output() {
        let mut r = Rig::new();
        let (out, err) = r.run(&r.read_line());
        assert!(out.contains("\"top\": \"tiny\""), "{out}");
        assert!(err.contains("step s1: ok"), "{err}");
        let (out, _) = r.run("db.stats");
        assert!(out.contains("\"insts\""), "{out}");
        assert_eq!(r.eng.len(), 2);
        let (out, _) = r.run("log");
        assert!(out.starts_with("s1   io.read_bookshelf"), "{out}");
        assert!(out.contains("s2   db.stats {}"), "{out}");
    }

    #[test]
    fn a_failed_line_is_reported_and_leaves_no_step() {
        let mut r = Rig::new();
        // No netlist yet: the contract check refuses the step.
        let (out, err) = r.run("design.uniquify");
        assert_eq!(out, "");
        assert!(err.contains("APP0701"), "{err}");
        assert_eq!(r.eng.len(), 0);
        // A command that runs and fails: a second read into a design that has one.
        r.run(&r.read_line());
        let (_, err) = r.run(&r.read_line());
        assert!(err.contains("BKS0106"), "{err}");
        assert_eq!(r.eng.len(), 1);
        // The session still works.
        let (out, _) = r.run("db.stats");
        assert!(out.contains("\"insts\""), "{out}");
        assert_eq!(r.eng.len(), 2);
    }

    #[test]
    fn a_bad_line_is_a_diagnostic_and_changes_nothing() {
        let mut r = Rig::new();
        for line in [
            "db.nope",
            "db.stats --bogus 1",
            "db.stats \"open",
            "set nonsense",
            "save",
            "\u{0}\u{1}",
        ] {
            let (out, err) = r.run(line);
            assert_eq!(out, "", "{line}");
            assert!(err.contains("APP0406"), "{line}: {err}");
        }
        assert_eq!(r.eng.len(), 0);
    }

    #[test]
    fn undo_and_redo_move_steps_and_the_next_line_runs_on_the_earlier_design() {
        let mut r = Rig::new();
        r.run(&r.read_line());
        let (before, _) = r.run("db.stats");
        r.run("db.stats");
        assert_eq!(r.eng.len(), 3);
        let full = r.hashes(&r.eng.flow());

        let (out, _) = r.run("undo");
        assert_eq!(out, "undone s3: db.stats\n");
        assert_eq!(r.eng.len(), 2);
        let (out, _) = r.run("undo");
        assert_eq!(out, "undone s2: db.stats\n");
        let (out, _) = r.run("redo");
        assert_eq!(out, "redone s2: db.stats\n");
        r.run("redo");
        assert_eq!(r.eng.len(), 3);
        assert_eq!(r.hashes(&r.eng.flow()), full);

        // Undo twice, then a new line: it works on the design of s1 and gets the name s2.
        r.run("undo");
        r.run("undo");
        let (after, err) = r.run("db.stats");
        assert_eq!(after, before, "{err}");
        assert_eq!(r.eng.len(), 2);
        assert_eq!(r.eng.steps[1].path.as_str(), "s2");
        // The new line cleared what could be redone.
        let (_, err) = r.run("redo");
        assert!(err.contains("APP0408"), "{err}");
    }

    #[test]
    fn nothing_to_undo_or_redo_is_a_diagnostic() {
        let mut r = Rig::new();
        let (_, err) = r.run("undo");
        assert!(err.contains("APP0407"), "{err}");
        let (_, err) = r.run("redo");
        assert!(err.contains("APP0408"), "{err}");
        r.run("db.stats");
        r.run("undo");
        let (_, err) = r.run("undo");
        assert!(err.contains("APP0407"), "{err}");
    }

    #[test]
    fn a_failed_line_is_not_undoable() {
        let mut r = Rig::new();
        r.run("db.stats");
        r.run("design.uniquify");
        r.run("undo");
        let (_, err) = r.run("undo");
        assert!(err.contains("APP0407"), "{err}");
    }

    #[test]
    fn saved_flow_replays_to_the_same_step_hashes() {
        let mut r = Rig::new();
        r.run("set run.seed=7");
        r.run(&r.read_line());
        r.run("db.stats");
        r.run("unset run.seed");
        r.run("db.stats");
        let file = r.path("saved.toml");
        let (out, err) = r.run(&format!("save {file}"));
        assert_eq!(out, format!("saved 3 step(s) to {file}\n"), "{err}");

        let want = r.hashes(&r.eng.flow());
        assert_eq!(want.as_object().unwrap().len(), 3);

        let run_dir = r.path("replay");
        let (o, e) = (Buf::default(), Buf::default());
        let code = crate::run(
            Registry::standard(&build()).unwrap(),
            build(),
            Ok(Workers::default()),
            false,
            ["sc", "--run-dir", &run_dir, "flow", "run", &file]
                .map(Into::into)
                .into(),
            Box::new(o.clone()),
            Box::new(e.clone()),
        );
        assert_eq!(code, 0, "{}", e.take());
        let lock: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(Path::new(&run_dir).join("config.lock")).unwrap(),
        )
        .unwrap();
        let got: serde_json::Map<_, _> = lock["steps"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(k, s)| (k.clone(), s["hash"].clone()))
            .collect();
        assert_eq!(serde_json::Value::from(got), want);
        // The knob made it into the file, and only on the step that had it.
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("\"run.seed\" = 7"), "{text}");
        assert_eq!(text.matches("run.seed").count(), 2, "{text}");
        // A different knob would have given different hashes.
        let mut other = r.eng.flow();
        other.steps[2].knobs.insert("run.seed".into(), 8.into());
        assert_ne!(r.hashes(&other)["s3"], want["s3"]);
    }

    #[test]
    fn save_refuses_an_existing_file_and_an_empty_session() {
        let mut r = Rig::new();
        let file = r.path("f.toml");
        let (_, err) = r.run(&format!("save {file}"));
        assert!(
            err.contains("APP0411") && err.contains("nothing to save"),
            "{err}"
        );
        assert!(!Path::new(&file).exists());
        r.run("db.stats");
        r.run(&format!("save {file}"));
        let first = std::fs::read_to_string(&file).unwrap();
        r.run("db.stats");
        let (out, err) = r.run(&format!("save {file}"));
        assert_eq!(out, "");
        assert!(err.contains("APP0409"), "{err}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), first);
        let (_, err) = r.run(&format!("save {}", r.path("no/such/dir/f.toml")));
        assert!(err.contains("IO0002"), "{err}");
    }

    #[test]
    fn set_checks_the_knob_like_set_does() {
        let mut r = Rig::new();
        let (_, err) = r.run("set no.such.knob=1");
        assert!(err.contains("APP0201"), "{err}");
        let (_, err) = r.run("set run.seed=banana");
        assert!(err.contains("API0004"), "{err}");
        let (_, err) = r.run("set run.threads=2");
        assert!(err.contains("APP0205"), "{err}");
        let (_, err) = r.run("unset run.seed");
        assert!(err.contains("APP0410"), "{err}");
        // Nothing was kept, so a line carries no knobs.
        r.run("db.stats");
        assert_eq!(r.eng.steps[0].knobs.len(), 0);
        r.run("set run.seed = 5");
        let (out, _) = r.run("knobs run.seed");
        assert!(out.contains("run.seed = 1  [set: 5]"), "{out}");
    }

    #[test]
    fn built_ins_print_text() {
        let mut r = Rig::new();
        let (out, _) = r.run("help");
        assert!(out.contains("undo") && out.contains("save FILE"), "{out}");
        let (out, _) = r.run("help db.stats");
        assert!(out.contains("Count the live objects"), "{out}");
        assert!(
            out.contains("DESCRIPTION") && out.contains("EXAMPLES"),
            "{out}"
        );
        let (out, _) = r.run("help knob run.seed");
        assert!(
            out.contains("run.seed") && out.contains("provenance"),
            "{out}"
        );
        let (out2, _) = r.run("help db stats");
        assert_eq!(out2, r.run("help db.stats").0);
        let (out, _) = r.run("help place");
        assert!(out.contains("legalize"), "{out}");
        let (out, _) = r.run("help knob");
        assert!(out.contains("run.seed"), "{out}");
        // A knob is not a topic without `knob`, as in `sc help`.
        let (_, err) = r.run("help run.seed");
        assert!(err.contains("APP0414"), "{err}");
        let (_, err) = r.run("help knob no.such");
        assert!(err.contains("APP0414"), "{err}");
        let (out, _) = r.run("help undo");
        assert!(out.contains("take back"), "{out}");
        let (_, err) = r.run("help nothing");
        assert!(err.contains("APP0414") && err.contains("nothing"), "{err}");
        let (_, err) = r.run("help knob no.such");
        assert!(err.contains("APP0414"), "{err}");
        let (out, _) = r.run("commands synth");
        assert!(
            out.contains("synth.elaborate") && !out.contains("db.stats"),
            "{out}"
        );
        let (out, _) = r.run("explain APP0406");
        assert!(out.starts_with("APP0406:"), "{out}");
        let (_, err) = r.run("explain ZZ9999");
        assert!(err.contains("APP0401"), "{err}");
    }

    #[test]
    fn quit_ends_the_loop() {
        let mut r = Rig::new();
        assert_eq!(r.eng.exec("quit", &mut r.io), Control::Quit);
        assert_eq!(r.eng.exec("exit", &mut r.io), Control::Quit);
    }

    #[test]
    fn a_session_writes_no_run_directory() {
        let mut r = Rig::new();
        r.run("db.stats");
        r.run(&r.read_line());
        let names: Vec<String> = std::fs::read_dir(r.dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        // Only the library that `io.read_bookshelf` was asked to write.
        assert_eq!(names, ["tiny.sclib"]);
    }

    /// The path of `p` relative to the current directory of the test, going up as needed.
    fn relative(p: &Path) -> String {
        let cwd = std::env::current_dir().unwrap();
        let up = cwd.components().count() - 1;
        let rest = p.strip_prefix("/").unwrap();
        format!("{}{}", "../".repeat(up), rest.display())
    }

    #[test]
    fn relative_paths_are_saved_absolute_and_replay_to_the_same_hashes() {
        let mut r = Rig::new();
        let d = Path::new(env!("CARGO_MANIFEST_DIR")).join("../sc-io/testdata/bookshelf/tiny");
        let d = d.canonicalize().unwrap();
        let f = |e: &str| relative(&d.join(format!("tiny.{e}")));
        let sclib = relative(&r.dir.path().canonicalize().unwrap().join("tiny.sclib"));
        let line = format!(
            "io.read_bookshelf --nodes {} --nets {} --pl {} --scl {} --sclib {sclib}",
            f("nodes"),
            f("nets"),
            f("pl"),
            f("scl")
        );
        assert!(line.contains("--nodes ../"), "{line}");
        let (out, err) = r.run(&line);
        assert!(out.contains("\"top\": \"tiny\""), "{out}{err}");
        r.run("db.stats");
        let file = r.path("rel.toml");
        r.run(&format!("save {file}"));
        let text = std::fs::read_to_string(&file).unwrap();
        // No relative file name is left in the file: every path param starts with `/`.
        for key in ["nodes", "nets", "pl", "scl", "sclib"] {
            let want = format!("{key} = \"/");
            assert!(text.contains(&want), "{key} in\n{text}");
        }
        assert!(!text.contains("\"../"), "{text}");
        // The saved flow means the same as the session, so it has the same hashes.
        let loaded = Flow::parse(&text, &file, &r.eng.reg).unwrap();
        assert_eq!(r.hashes(&loaded), r.hashes(&r.eng.flow()));
    }

    #[test]
    fn walk_reaches_nested_and_list_paths() {
        let mut v = serde_json::json!({
            "path": "a", "none": null,
            "design": {"sdc": "b"},
            "libs": [{"path": "c"}, {"path": "d"}],
            "files": ["e", "f"],
        });
        let mut seen = Vec::new();
        for p in [
            "path",
            "none",
            "design.sdc",
            "libs[].path",
            "files",
            "missing.x",
        ] {
            let segs: Vec<&str> = p.split('.').collect();
            walk(&mut v, &segs, &mut |s| seen.push(s.clone()));
        }
        assert_eq!(seen, ["a", "b", "c", "d", "e", "f"]);
    }

    #[test]
    fn the_session_keeps_at_most_max_lines() {
        let mut r = Rig::new();
        r.run("db.stats");
        let step = r.eng.steps[0].clone();
        r.eng.steps = vec![step; MAX_LINES];
        let (out, err) = r.run("db.stats");
        assert_eq!(out, "");
        assert!(err.contains("APP0412"), "{err}");
        assert_eq!(r.eng.len(), MAX_LINES);
        // Undo makes room again.
        r.run("undo");
        assert_eq!(r.eng.len(), MAX_LINES - 1);
    }

    #[test]
    fn dropping_the_engine_removes_its_folder() {
        let r = Rig::new();
        let root = r.eng.root();
        assert!(root.join("run").is_dir());
        drop(r.eng);
        assert!(!root.exists());
    }

    #[test]
    fn save_leaves_no_temporary_file_and_no_partial_file() {
        let mut r = Rig::new();
        r.run("db.stats");
        let file = r.path("a.toml");
        r.run(&format!("save {file}"));
        r.run(&format!("save {file}"));
        let names: Vec<String> = std::fs::read_dir(r.dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["a.toml"]);
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(Flow::parse(&text, &file, &r.eng.reg).is_ok());
    }
}
