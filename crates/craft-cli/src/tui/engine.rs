//! The state of an interactive `siliconcraft run` and the execution of one line. No terminal code.
//!
//! The session is a run like any other: [`Engine::open`] claims the run directory and opens
//! its sinks with `open_execution_live`, runs the flow of `siliconcraft run -i FLOW` if there is one,
//! and every typed line that runs a registry command becomes one step of the run's flow
//! (`s1`, `s2`, ...), run alone with `--from` and `--to` set to it through the same session,
//! checks, hashes and sinks. So a typed line is in `events.jsonl` and its checkpoint is in the
//! run directory, and `undo` and `redo` only move steps between the flow and a stack: the
//! design of any step is its checkpoint. A step number is never used twice, also after a
//! failed or undone line. After a line that ran, `config.lock` is rewritten for the flow so
//! far. `save` writes the steps that are not undone, under their own paths, so a saved file
//! replays to the same step hashes.

use std::fmt::Write as _;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use craft_api::diag::Diagnostic;
use craft_api::event::StepStatus;
use sc_app::Registry;
use sc_app::codes::{
    CODE_UNKNOWN, HELP_TOPIC_UNKNOWN, SAVE_HERMETIC, SHELL_KNOB_NOT_SET, SHELL_LINE,
    SHELL_NOTHING_TO_REDO, SHELL_NOTHING_TO_SAVE, SHELL_NOTHING_TO_UNDO, SHELL_SAVE_EXISTS,
};
use sc_app::flow::{Flow, Step, StepPath};
use sc_app::prepare::{RunOptions, prepare};
use sc_app::resolve::resolve;
use sc_app::run::{Invocation, open_execution_live, rewrite_config_lock_steps};
use sc_app::session::{CancelHandle, OpenRun, RunReport, Session};
use sc_app::sink::Sink;
use sc_app::stream::StreamListener;
use sc_app::stream::file::StreamWriter;

use super::catalog::Catalog;
use super::helpview;
use super::line::{BUILTINS, Line, parse};

/// What the loop does after a line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Control {
    Continue,
    Quit,
}

/// Where the engine writes what is not in the record: the text of built-ins and the output
/// of a step, and diagnostics of lines that did not run.
pub(crate) trait Out {
    fn text(&mut self, text: &str);
    /// Whether the text of a help page may carry escapes for bold, colour and dim (only the
    /// drawn session does; plain output never does).
    fn styled(&self) -> bool {
        false
    }
    /// A help page or list, with escapes if [`styled`](Self::styled).
    fn page(&mut self, text: &str) {
        self.text(text);
    }
    fn diag(&mut self, d: Diagnostic);
}

/// A step of the session and whether it ran here (so it has a checkpoint or an alias).
#[derive(Debug, Clone)]
struct Entry {
    step: Step,
    ran: bool,
}

pub(crate) struct Engine {
    reg: Arc<Registry>,
    cat: Arc<Catalog>,
    /// The options of the run, without a selection.
    base: RunOptions,
    session: Session,
    run: Option<OpenRun>,
    /// The run directory, if the run has one, for `config.lock`.
    root: Option<PathBuf>,
    /// The knobs table of the flow given to `siliconcraft run -i`.
    flow_knobs: toml::Table,
    /// The steps of the session in run order.
    steps: Vec<Entry>,
    /// The steps that `undo` took back, the next one to redo last.
    undone: Vec<Entry>,
    /// Knobs set with `set`; every new step carries them.
    staged: toml::Table,
    /// Cancels the running step.
    cancel: CancelHandle,
    /// The number of the next typed step; it only grows.
    next: u32,
    /// The flow of the invocation and its options, until [`Engine::start`] runs it.
    first: Option<(Flow, RunOptions)>,
}

/// An engine and the writer of `stream.jsonl`.
pub(crate) struct Opened {
    pub engine: Engine,
    pub live: Option<Arc<StreamWriter>>,
}

impl Engine {
    /// Claims the run directory of `inv` and opens its sinks (those of the run directory,
    /// `stream.jsonl`, then `extra`). [`Engine::start`] runs the flow of `inv`.
    ///
    /// # Errors
    /// The errors of `open_execution_live`.
    pub(crate) fn open(
        reg: Arc<Registry>,
        cat: Arc<Catalog>,
        inv: Invocation,
        extra: Vec<Box<dyn Sink>>,
        live: Vec<Arc<dyn StreamListener>>,
        cancel: CancelHandle,
    ) -> Result<Opened, Diagnostic> {
        let flow = inv.flow.clone();
        let opts = inv.opts.clone();
        let root = inv.run_dir.clone();
        let (session, run, writer) =
            open_execution_live(Arc::clone(&reg), inv, extra, live, cancel.clone())?;
        let opts_first = opts.clone();
        let base = RunOptions {
            from: None,
            to: None,
            ..opts
        };
        Ok(Opened {
            engine: Engine {
                reg,
                cat,
                base,
                session,
                run: Some(run),
                root,
                flow_knobs: flow.knobs.clone(),
                steps: Vec::new(),
                first: Some((flow, opts_first)),
                undone: Vec::new(),
                staged: toml::Table::new(),
                cancel,
                next: 1,
            },
            live: writer,
        })
    }

    /// Runs the flow of the invocation, if it has steps, and takes its steps into the
    /// session; a typed line then continues on the last step that ran. Call it once.
    ///
    /// # Errors
    /// The errors of running the flow (see `Session::run_in`).
    pub(crate) fn start(&mut self) -> Result<Option<RunReport>, Diagnostic> {
        let Some((flow, opts)) = self.first.take() else {
            return Ok(None);
        };
        if flow.steps.is_empty() {
            return Ok(None);
        }
        let Some(run) = self.run.as_mut() else {
            return Ok(None);
        };
        let report = match run.take_checked() {
            Some(p) => self.session.run_in_prepared(run, &flow, &p, &opts)?,
            None => self.session.run_in(run, &flow, &opts)?,
        };
        self.steps = flow
            .steps
            .iter()
            .map(|s| Entry {
                step: s.clone(),
                ran: report
                    .steps
                    .iter()
                    .any(|(p, st)| p == s.path.as_str() && *st == StepStatus::Ok),
            })
            .collect();
        Ok(Some(report))
    }

    /// The rows, stops and details of the stream that did not fit their kind so far.
    pub(crate) fn bad_events(&self) -> u64 {
        self.session.bad_events()
    }

    /// The run directory, if the run has one.
    pub(crate) fn root(&self) -> Option<&Path> {
        self.root.as_deref()
    }

    /// Finishes the sinks of the run.
    ///
    /// # Errors
    /// The first error of a sink.
    pub(crate) fn finish(mut self) -> Result<(), Diagnostic> {
        self.run.take().map_or(Ok(()), OpenRun::finish)
    }

    /// How many steps the session holds (not undone).
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.steps.len()
    }

    /// The flow of the steps of the session.
    pub(crate) fn flow(&self) -> Flow {
        Flow {
            knobs: self.flow_knobs.clone(),
            steps: self.steps.iter().map(|e| e.step.clone()).collect(),
        }
    }

    /// The options of a run of step `only` alone.
    fn options(&self, only: &str) -> RunOptions {
        RunOptions {
            from: Some(only.to_owned()),
            to: Some(only.to_owned()),
            ..self.base.clone()
        }
    }

    /// Runs one line.
    pub(crate) fn exec(&mut self, line: &str, out: &mut dyn Out) -> Control {
        let parsed = match parse(&self.cat, line) {
            Ok(l) => l,
            Err(e) => {
                out.diag(Diagnostic::new(SHELL_LINE, e.0));
                return Control::Continue;
            }
        };
        match parsed {
            Line::Empty => {}
            Line::Quit => return Control::Quit,
            Line::Text(t) => out.text(&t),
            Line::Help(words) => self.help(&words, out),
            Line::Commands(prefix) => {
                let t = helpview::commands(&self.cat, &prefix.unwrap_or_default(), out.styled());
                out.page(&t);
            }
            Line::Knobs(prefix) => self.knobs(&prefix.unwrap_or_default(), out),
            Line::Set { name, text } => self.set(&name, &text, out),
            Line::Unset(name) => {
                if self.staged.remove(&name).is_none() {
                    out.diag(Diagnostic::new(
                        SHELL_KNOB_NOT_SET,
                        format!("knob `{name}` is not set in this session"),
                    ));
                }
            }
            Line::Log => out.text(&self.log()),
            Line::Undo => self.undo(out),
            Line::Redo => self.redo(out),
            Line::Save(file) => self.save(&file, out),
            Line::Explain(code) => self.explain(&code, out),
            Line::Run { id, params } => self.run(&id, params, out),
        }
        Control::Continue
    }

    fn help(&self, words: &[String], out: &mut dyn Out) {
        let styled = out.styled();
        let Some(first) = words.first() else {
            out.page(&helpview::builtins(styled));
            return;
        };
        if let ([_], Some((_, usage, summary))) =
            (words, BUILTINS.iter().find(|(n, _, _)| n == first))
        {
            out.text(&format!("{usage}\n  {summary}\n"));
        } else if let Some(h) = self.cat.topic_help(words, styled) {
            out.page(&h);
        } else {
            out.diag(Diagnostic::new(
                HELP_TOPIC_UNKNOWN,
                format!(
                    "`{}` is not a command, a knob or a built-in; `help` lists the built-ins, \
                     `commands` the commands and `knobs` the knobs",
                    words.join(" ")
                ),
            ));
        }
    }

    fn knobs(&self, prefix: &str, out: &mut dyn Out) {
        let t = helpview::knobs(self.cat.knobs(), &self.staged, prefix, out.styled());
        out.page(&t);
    }

    /// Checks a knob like `--set` does, and keeps it for the lines that follow.
    fn set(&mut self, name: &str, text: &str, out: &mut dyn Out) {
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
            out.diag(d);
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
            pipeline: None,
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
            out.diag(d);
            return;
        }
        self.staged.insert(name.to_owned(), value);
    }

    fn log(&self) -> String {
        let mut t = String::new();
        for e in &self.steps {
            let s = &e.step;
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

    fn undo(&mut self, out: &mut dyn Out) {
        match self.steps.pop() {
            Some(e) => {
                out.text(&format!(
                    "undone {}: {}\n",
                    e.step.path.as_str(),
                    e.step.command
                ));
                self.undone.push(e);
            }
            None => out.diag(Diagnostic::new(
                SHELL_NOTHING_TO_UNDO,
                "no step to undo: no line has run, or all are undone",
            )),
        }
    }

    fn redo(&mut self, out: &mut dyn Out) {
        match self.undone.pop() {
            Some(e) => {
                out.text(&format!(
                    "redone {}: {}\n",
                    e.step.path.as_str(),
                    e.step.command
                ));
                self.steps.push(e);
            }
            None => out.diag(Diagnostic::new(
                SHELL_NOTHING_TO_REDO,
                "no step to redo: nothing was undone, or a new line ran after the undo",
            )),
        }
    }

    /// Rewrites `config.lock` for `flow`, the flow of the session: every step that ran, on
    /// every branch, with the hashes of a check of the whole flow.
    fn write_lock(&self, flow: &Flow) -> Result<(), Diagnostic> {
        let Some(root) = &self.root else {
            return Ok(());
        };
        let all = prepare(&self.reg, flow, &self.base)?;
        let ran: Vec<usize> = (0..self.steps.len())
            .filter(|&i| self.steps[i].ran)
            .collect();
        rewrite_config_lock_steps(&self.reg, flow, &all, &ran, root)
    }

    /// The flow to save: the steps of the session with the `--set` values of the run in the
    /// knobs table of the flow, and over the same knob of a step that sets it, so the file
    /// means what the session ran.
    fn saved_flow(&self) -> Result<Flow, Diagnostic> {
        let mut flow = self.flow();
        for (name, value) in &self.base.set {
            let v = toml::Value::try_from(value).map_err(|e| {
                Diagnostic::new(
                    craft_format::IO0002,
                    format!("cannot write the value of knob `{name}`: {e}"),
                )
            })?;
            flow.knobs.insert(name.clone(), v.clone());
            for step in &mut flow.steps {
                if step.knobs.contains_key(name) {
                    step.knobs.insert(name.clone(), v.clone());
                }
            }
        }
        Ok(flow)
    }

    fn save(&self, file: &str, out: &mut dyn Out) {
        if self.steps.is_empty() {
            out.diag(Diagnostic::new(
                SHELL_NOTHING_TO_SAVE,
                "nothing to save: the session has no step",
            ));
            return;
        }
        let text = match self.saved_flow().and_then(|f| f.to_toml()) {
            Ok(t) => t,
            Err(d) => return out.diag(d),
        };
        match write_new(Path::new(file), &text) {
            Ok(()) => {
                out.text(&format!("saved {} step(s) to {file}\n", self.steps.len()));
                if self.base.hermetic {
                    out.diag(Diagnostic::new(
                        SAVE_HERMETIC,
                        format!(
                            "`{file}` holds no hermetic mode; run it with `siliconcraft run --hermetic` \
                             to check it the same way"
                        ),
                    ));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                out.diag(Diagnostic::new(
                    SHELL_SAVE_EXISTS,
                    format!("`{file}` exists; `save` does not replace a file"),
                ));
            }
            Err(e) => out.diag(Diagnostic::new(
                craft_format::IO0002,
                format!("cannot write `{file}`: {e}"),
            )),
        }
    }

    fn explain(&self, code: &str, out: &mut dyn Out) {
        match self.reg.code(code) {
            Some(info) => out.text(&format!(
                "{code}: {}\n\n{}\n",
                info.summary, info.explanation
            )),
            None => out.diag(Diagnostic::new(
                CODE_UNKNOWN,
                format!("unknown diagnostic code `{code}`"),
            )),
        }
    }

    /// The next step path `sN` that no step of the flow, the undo stack or an earlier line
    /// has used. The counter only grows.
    fn next_path(&mut self) -> Option<StepPath> {
        loop {
            let name = format!("s{}", self.next);
            self.next = self.next.checked_add(1)?;
            let taken = self
                .steps
                .iter()
                .chain(&self.undone)
                .any(|e| e.step.path.as_str() == name);
            if !taken {
                return StepPath::parse(&name).ok();
            }
        }
    }

    /// Appends the line as a step on the design of the last step that ran, and runs it
    /// alone. A step that fails is dropped again, so the flow holds only steps that ran; the
    /// record keeps it.
    fn run(&mut self, id: &str, params: serde_json::Value, out: &mut dyn Out) {
        let Some(path) = self.next_path() else {
            return;
        };
        let mut params = params;
        if let Some(c) = self.reg.command(id) {
            let meta = c.meta();
            absolutize(&mut params, meta.inputs.iter().chain(meta.outputs));
        }
        let name = path.as_str().to_owned();
        let input = self.steps.iter().rposition(|e| e.ran);
        self.steps.push(Entry {
            step: Step {
                path,
                command: id.to_owned(),
                params,
                knobs: self.staged.clone(),
                pipeline: None,
                enabled: true,
                input,
                pre: Vec::new(),
                post: Vec::new(),
            },
            ran: true,
        });
        let flow = self.flow();
        let opts = self.options(&name);
        let checked = match prepare(&self.reg, &flow, &opts) {
            Ok(p) => p,
            Err(d) => {
                self.steps.pop();
                out.diag(d);
                return;
            }
        };
        let Some(run) = self.run.as_mut() else {
            self.steps.pop();
            return;
        };
        self.cancel.clear();
        let result = self.session.run_in_prepared(run, &flow, &checked, &opts);
        self.cancel.clear();
        match result {
            // A step that kept its state on a cancel is stored: it stays in the session.
            Ok(report) if report.ok || report.cancelled => {
                self.undone.clear();
                if let Err(d) = self.write_lock(&flow) {
                    out.diag(d);
                }
                if let Some((_, value)) = report.outputs.last()
                    && let Ok(pretty) = serde_json::to_string_pretty(value)
                {
                    out.text(&format!("{pretty}\n"));
                }
            }
            Ok(_) => {
                self.steps.pop();
            }
            Err(d) => {
                self.steps.pop();
                out.diag(d);
            }
        }
    }
}

/// Makes the file names in the params at `paths` (the `inputs` and `outputs` of the command
/// meta, as field paths) absolute, so the lines and a saved flow mean the same from any
/// directory. A path that exists is canonicalized; one that does not is made absolute with
/// its folder canonicalized when that exists.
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

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Mutex;

    use craft_cmd_base::BuildId;
    use craft_cmd_base::parse_set;
    use craft_worker::Workers;
    use sc_app::config::config_lock;

    use super::*;
    use crate::plain::{PlainOut, item_text};
    use crate::snippet::Snippets;
    use crate::view::{HistoryItem, View};

    /// A writer whose bytes the test can take.
    #[derive(Clone, Default)]
    pub(crate) struct Buf(pub(crate) Arc<Mutex<Vec<u8>>>);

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
        pub(crate) fn take(&self) -> String {
            let bytes = std::mem::take(&mut *self.0.lock().unwrap());
            String::from_utf8(bytes).unwrap()
        }
    }

    /// Text to `out`, diagnostics to `err` as plain output prints them.
    struct TestOut {
        out: Buf,
        err: Buf,
        styled: bool,
    }

    impl Out for TestOut {
        fn styled(&self) -> bool {
            self.styled
        }

        fn text(&mut self, text: &str) {
            self.out.write_all(text.as_bytes()).unwrap();
        }

        fn diag(&mut self, d: Diagnostic) {
            let t = item_text(&HistoryItem::Diag(Box::new(d)), false, &mut Snippets::new());
            self.err.write_all(t.as_bytes()).unwrap();
        }
    }

    fn build() -> BuildId {
        BuildId::from_parts("0.0.0", Some("0123456789ab"), false)
    }

    fn opts() -> RunOptions {
        RunOptions {
            from: None,
            to: None,
            set: Vec::new(),
            hermetic: false,
            python: false,
            build: build(),
            workers: Workers::default(),
        }
    }

    struct Rig {
        eng: Option<Engine>,
        reg: Arc<Registry>,
        out: TestOut,
        dir: tempfile::TempDir,
        run: PathBuf,
    }

    impl Rig {
        fn new() -> Rig {
            Rig::with(
                Flow {
                    knobs: toml::Table::new(),
                    steps: Vec::new(),
                },
                opts(),
                None,
            )
        }

        fn with(flow: Flow, opts: RunOptions, sarif: Option<&str>) -> Rig {
            let (out, err) = (Buf::default(), Buf::default());
            let reg = Arc::new(Registry::standard(&build()).unwrap());
            let cat = Arc::new(Catalog::new(&reg, &build()));
            let dir = tempfile::tempdir().unwrap();
            let run = dir.path().join("run");
            let inv = Invocation {
                flow,
                opts,
                run_dir: Some(run.clone()),
                input_run: None,
                sarif: sarif.map(|s| dir.path().join(s)),
                notes: Vec::new(),
            };
            let plain = PlainOut::new(err.clone(), false, View::new(&reg));
            let opened = Engine::open(
                Arc::clone(&reg),
                cat,
                inv,
                vec![Box::new(plain)],
                Vec::new(),
                CancelHandle::default(),
            )
            .unwrap();
            let mut eng = opened.engine;
            eng.start().unwrap();
            Rig {
                eng: Some(eng),
                reg,
                out: TestOut {
                    out,
                    err,
                    styled: false,
                },
                dir,
                run,
            }
        }

        fn eng(&self) -> &Engine {
            self.eng.as_ref().unwrap()
        }

        /// Runs a line and returns what it wrote to standard output and to standard error.
        fn run(&mut self, line: &str) -> (String, String) {
            let c = self.eng.as_mut().unwrap().exec(line, &mut self.out);
            assert_eq!(c, Control::Continue, "{line}");
            (self.out.out.take(), self.out.err.take())
        }

        fn finish(&mut self) {
            self.eng.take().unwrap().finish().unwrap();
        }

        fn path(&self, name: &str) -> String {
            self.dir.path().join(name).to_str().unwrap().to_owned()
        }

        fn paths(&self) -> Vec<String> {
            self.eng()
                .steps
                .iter()
                .map(|e| e.step.path.as_str().to_owned())
                .collect()
        }

        /// The line that reads the tiny Bookshelf design.
        fn read_line(&self) -> String {
            let d = Path::new(crate::manifest_dir()).join("../sc-io/testdata/bookshelf/tiny");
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
            let p = prepare(&self.reg, flow, &opts()).unwrap();
            let lock =
                config_lock(&self.reg, flow, &p.steps, &p.res, &p.hashes, &p.identity).unwrap();
            lock_hashes(&serde_json::to_value(lock).unwrap())
        }

        fn lock(&self) -> serde_json::Value {
            let text = std::fs::read_to_string(self.run.join("config.lock")).unwrap();
            serde_json::from_str(&text).unwrap()
        }
    }

    /// The step hashes of a lock file, by step path.
    fn lock_hashes(lock: &serde_json::Value) -> serde_json::Value {
        lock["steps"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(k, s)| (k.clone(), s["hash"].clone()))
            .collect::<serde_json::Map<_, _>>()
            .into()
    }

    #[test]
    fn lines_run_as_steps_and_print_the_output() {
        let mut r = Rig::new();
        let (out, err) = r.run(&r.read_line());
        assert!(out.contains("\"top\": \"tiny\""), "{out}");
        assert!(err.starts_with("\u{2713} s1\n"), "{err}");
        let (out, _) = r.run("db.stats");
        assert!(out.contains("\"insts\""), "{out}");
        assert_eq!(r.eng().len(), 2);
        let (out, _) = r.run("log");
        assert!(out.starts_with("s1   io.read_bookshelf"), "{out}");
        assert!(out.contains("s2   db.stats {}"), "{out}");
    }

    #[test]
    fn a_failed_line_is_reported_and_leaves_no_step() {
        let mut r = Rig::new();
        // No netlist yet: the contract check refuses the step.
        let (out, err) = r.run("place.split_ties");
        assert_eq!(out, "");
        assert!(err.contains("APP0701"), "{err}");
        assert_eq!(r.eng().len(), 0);
        // A command that runs and fails: a second read into a design that has one.
        r.run(&r.read_line());
        let (_, err) = r.run(&r.read_line());
        assert!(err.contains("BKS0106"), "{err}");
        assert_eq!(r.eng().len(), 1);
        // The session still works.
        let (out, _) = r.run("db.stats");
        assert!(out.contains("\"insts\""), "{out}");
        assert_eq!(r.eng().len(), 2);
    }

    #[test]
    fn a_bad_line_is_a_diagnostic_and_changes_nothing() {
        let mut r = Rig::new();
        for line in [
            "db.nope",
            "db.stats --bogus 1",
            "db.stats \"open",
            "db.stats --trace x=debug",
            "set nonsense",
            "save",
            "\u{0}\u{1}",
        ] {
            let (out, err) = r.run(line);
            assert_eq!(out, "", "{line}");
            assert!(err.contains("APP0406"), "{line}: {err}");
        }
        assert_eq!(r.eng().len(), 0);
    }

    #[test]
    fn undo_redo_use_run_directory_checkpoints() {
        let mut r = Rig::new();
        r.run(&r.read_line());
        let (before, _) = r.run("db.stats");
        r.run("db.stats");
        assert_eq!(r.eng().len(), 3);
        let full = r.hashes(&r.eng().flow());

        let (out, _) = r.run("undo");
        assert_eq!(out, "undone s3: db.stats\n");
        assert_eq!(r.eng().len(), 2);
        let (out, _) = r.run("undo");
        assert_eq!(out, "undone s2: db.stats\n");
        let (out, _) = r.run("redo");
        assert_eq!(out, "redone s2: db.stats\n");
        r.run("redo");
        assert_eq!(r.eng().len(), 3);
        assert_eq!(r.hashes(&r.eng().flow()), full);

        // Undo twice, then a new line: it works on the design of s1, loaded from the
        // checkpoint in the run directory, and gets a new number.
        r.run("undo");
        r.run("undo");
        let (after, err) = r.run("db.stats");
        assert_eq!(after, before, "{err}");
        assert_eq!(r.paths(), ["s1", "s4"]);
        assert_eq!(r.eng().steps[1].step.input, Some(0));
        let names: Vec<String> = std::fs::read_dir(r.run.join("checkpoints"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(names.iter().any(|n| n.starts_with("s1.")), "{names:?}");
        // The new line cleared what could be redone.
        let (_, err) = r.run("redo");
        assert!(err.contains("APP0408"), "{err}");
    }

    #[test]
    fn step_numbers_are_never_reused() {
        let mut r = Rig::new();
        r.run("db.stats");
        r.run("db.stats");
        r.run("undo");
        r.run("db.stats");
        assert_eq!(r.paths(), ["s1", "s3"]);
        // A refused line (no netlist yet) uses a number too.
        r.run("place.split_ties");
        r.run(&r.read_line());
        // A line that runs and fails: a second read into a design that has one.
        let (_, err) = r.run(&r.read_line());
        assert!(err.contains("BKS0106"), "{err}");
        r.run("db.stats");
        assert_eq!(r.paths(), ["s1", "s3", "s5", "s7"]);
        r.finish();
        // The record keeps every line that ran: the undone one and the failed one too.
        let events = std::fs::read_to_string(r.run.join("events.jsonl")).unwrap();
        for s in ["s1", "s2", "s3", "s5", "s6", "s7"] {
            assert!(
                events.contains(&format!("\"step\":\"{s}\"")),
                "{s} in\n{events}"
            );
        }
        let failed = events
            .lines()
            .find(|l| l.contains("\"step\":\"s6\"") && l.contains("step_end"))
            .unwrap();
        assert!(failed.contains("failed"), "{failed}");
    }

    #[test]
    fn the_lock_holds_every_branch_that_ran() {
        let reg = Registry::standard(&build()).unwrap();
        let text = "[[step]]\npath = \"a\"\ncommand = \"db.stats\"\n\n\
                    [[step]]\npath = \"b\"\ncommand = \"db.stats\"\nafter = \"a\"\n\n\
                    [[step]]\npath = \"c\"\ncommand = \"db.stats\"\nafter = \"a\"\n";
        let flow = Flow::parse(text, "f.toml", &reg).unwrap();
        let mut r = Rig::with(flow, opts(), None);
        let (_, err) = r.run("db.stats");
        assert!(err.contains("\u{2713} s1"), "{err}");
        let lock = r.lock();
        let steps: Vec<&String> = lock["steps"].as_object().unwrap().keys().collect();
        assert_eq!(steps, ["a", "b", "c", "s1"], "{lock}");
        // The hashes are those of the whole flow.
        assert_eq!(lock_hashes(&lock), r.hashes(&r.eng().flow()));
    }

    #[test]
    fn save_under_set_replays_to_the_same_step_hashes() {
        let mut o = opts();
        o.set = vec![parse_set("run.seed=7").unwrap()];
        let mut r = Rig::with(
            Flow {
                knobs: toml::Table::new(),
                steps: Vec::new(),
            },
            o,
            None,
        );
        r.run(&r.read_line());
        // A step that sets the knob itself: `--set` wins over it in the session.
        r.run("set run.seed=3");
        r.run("db.stats");
        let file = r.path("set.toml");
        let (_, err) = r.run(&format!("save {file}"));
        assert!(!err.contains("APP0420"), "{err}");
        let session = lock_hashes(&r.lock());
        let run_dir = r.path("replay");
        let (o, e) = (Buf::default(), Buf::default());
        let code = crate::run(
            Registry::standard(&build()).unwrap(),
            build(),
            Ok(Workers::default()),
            false,
            ["siliconcraft", "--run-dir", &run_dir, "run", &file]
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
        assert_eq!(lock_hashes(&lock), session);
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(
            !text.contains("run.seed\" = 3"),
            "--set wins in the file: {text}"
        );
    }

    #[test]
    fn save_under_hermetic_says_the_mode_is_not_in_the_file() {
        let mut o = opts();
        o.hermetic = true;
        let mut r = Rig::with(
            Flow {
                knobs: toml::Table::new(),
                steps: Vec::new(),
            },
            o,
            None,
        );
        r.run("db.stats");
        let file = r.path("h.toml");
        let (out, err) = r.run(&format!("save {file}"));
        assert!(out.starts_with("saved 1 step(s)"), "{out}");
        assert!(
            err.contains("APP0420") && err.contains("--hermetic"),
            "{err}"
        );
    }

    #[test]
    fn typed_lines_append_to_one_record() {
        let mut r = Rig::new();
        r.run(&r.read_line());
        r.run("db.stats");
        // `config.lock` holds the flow so far.
        let lock = r.lock();
        let steps = lock["steps"].as_object().unwrap();
        assert_eq!(steps.keys().collect::<Vec<_>>(), ["s1", "s2"], "{lock}");
        assert_eq!(lock_hashes(&lock), r.hashes(&r.eng().flow()));
        r.finish();
        let events = std::fs::read_to_string(r.run.join("events.jsonl")).unwrap();
        let begins: Vec<&str> = events
            .lines()
            .filter(|l| l.contains("\"kind\":\"step_begin\""))
            .collect();
        assert_eq!(begins.len(), 2, "{events}");
        assert!(r.run.join("stream.jsonl").is_file());
    }

    #[test]
    fn interactive_accepts_run_options() {
        let mut o = opts();
        o.set = vec![parse_set("run.seed=7").unwrap()];
        let mut r = Rig::with(
            Flow {
                knobs: toml::Table::new(),
                steps: Vec::new(),
            },
            o,
            Some("diags.sarif"),
        );
        r.run("db.stats");
        let lock = r.lock();
        assert_eq!(lock["knobs"]["run.seed"], 7, "{lock}");
        r.finish();
        assert!(Path::new(&r.path("diags.sarif")).is_file());
    }

    #[test]
    fn a_flow_runs_first_and_lines_continue_it() {
        let reg = Registry::standard(&build()).unwrap();
        let text = "[[step]]\npath = \"stats\"\ncommand = \"db.stats\"\n";
        let flow = Flow::parse(text, "f.toml", &reg).unwrap();
        let mut r = Rig::with(flow, opts(), None);
        let (_, err) = r.run("db.stats");
        assert!(err.contains("\u{2713} s1"), "{err}");
        assert_eq!(r.paths(), ["stats", "s1"]);
        assert_eq!(r.eng().steps[1].step.input, Some(0));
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
        r.run("place.split_ties");
        r.run("undo");
        let (_, err) = r.run("undo");
        assert!(err.contains("APP0407"), "{err}");
    }

    #[test]
    fn save_replays_to_the_same_step_hashes() {
        let mut r = Rig::new();
        r.run("set run.seed=7");
        r.run(&r.read_line());
        r.run("db.stats");
        r.run("unset run.seed");
        r.run("db.stats");
        r.run("db.stats");
        // The undone step is not saved; the others keep their paths.
        r.run("undo");
        let file = r.path("saved.toml");
        let (out, err) = r.run(&format!("save {file}"));
        assert_eq!(out, format!("saved 3 step(s) to {file}\n"), "{err}");

        let want = r.hashes(&r.eng().flow());
        assert_eq!(
            want.as_object().unwrap().keys().collect::<Vec<_>>(),
            ["s1", "s2", "s3"]
        );
        // The session's own lock has the same hashes.
        r.run("db.stats");
        let session = lock_hashes(&r.lock());
        for k in ["s1", "s2", "s3"] {
            assert_eq!(session[k], want[k], "{k}");
        }

        let run_dir = r.path("replay");
        let (o, e) = (Buf::default(), Buf::default());
        let code = crate::run(
            Registry::standard(&build()).unwrap(),
            build(),
            Ok(Workers::default()),
            false,
            ["siliconcraft", "--run-dir", &run_dir, "run", &file]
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
        assert_eq!(lock_hashes(&lock), want);
        // The knob made it into the file, and only on the step that had it.
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("\"run.seed\" = 7"), "{text}");
        assert_eq!(text.matches("run.seed").count(), 2, "{text}");
        // A different knob would have given different hashes.
        let mut other = r.eng().flow();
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
        assert_eq!(r.eng().steps[0].step.knobs.len(), 0);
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
        // A knob is not a topic without `knob`, as in `siliconcraft help`.
        let (_, err) = r.run("help run.seed");
        assert!(err.contains("APP0414"), "{err}");
        let (_, err) = r.run("help knob no.such");
        assert!(err.contains("APP0414"), "{err}");
        let (out, _) = r.run("help undo");
        assert!(out.contains("take back"), "{out}");
        let (_, err) = r.run("help nothing");
        assert!(err.contains("APP0414") && err.contains("nothing"), "{err}");
        let (out, _) = r.run("commands synth");
        assert!(
            out.lines()
                .any(|l| l.split_whitespace().next() == Some("synth.check"))
                && !out.contains("db.stats"),
            "{out}"
        );
        let (out, _) = r.run("commands");
        assert!(
            out.lines()
                .any(|l| l.split_whitespace().next() == Some("elaborate")),
            "{out}"
        );
        let (out, _) = r.run("explain APP0406");
        assert!(out.starts_with("APP0406:"), "{out}");
        let (_, err) = r.run("explain ZZ9999");
        assert!(err.contains("APP0401"), "{err}");
    }

    /// The pages of a drawn session have bold titles and coloured names; the plain ones have
    /// no escape byte, whatever the page.
    #[test]
    fn help_pages_have_escapes_only_when_styled() {
        let lines = [
            "help",
            "help db.stats",
            "help knob run.seed",
            "help knob",
            "commands db",
            "knobs run",
        ];
        let mut r = Rig::new();
        for line in lines {
            let (plain, _) = r.run(line);
            assert!(!plain.contains('\x1b'), "{line}: {plain:?}");
            assert!(!plain.is_empty(), "{line}");
        }
        r.out.styled = true;
        let (page, _) = r.run("help db.stats");
        assert!(page.contains("\x1b[1mNAME\x1b[0m"), "{page}");
        assert!(page.contains("\x1b[36m"), "{page}");
        let (list, _) = r.run("commands db");
        assert!(list.contains("\x1b[36mdb.stats\x1b[0m"), "{list}");
        assert!(list.contains("\x1b[2m"), "{list}");
        let (top, _) = r.run("help");
        assert!(top.starts_with("\x1b[1mBuilt-ins\x1b[0m\n"), "{top}");
        for line in lines {
            r.out.styled = false;
            let (plain, _) = r.run(line);
            r.out.styled = true;
            let (styled, _) = r.run(line);
            assert_eq!(
                crate::tui::sgr::strip(&styled),
                plain,
                "{line}: the same text, with and without escapes"
            );
        }
    }

    #[test]
    fn quit_ends_the_loop() {
        let mut r = Rig::new();
        let eng = r.eng.as_mut().unwrap();
        assert_eq!(eng.exec("quit", &mut r.out), Control::Quit);
        assert_eq!(eng.exec("exit", &mut r.out), Control::Quit);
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
        let d = Path::new(crate::manifest_dir()).join("../sc-io/testdata/bookshelf/tiny");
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
        let loaded = Flow::parse(&text, &file, &r.reg).unwrap();
        assert_eq!(r.hashes(&loaded), r.hashes(&r.eng().flow()));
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
    fn save_leaves_no_temporary_file_and_no_partial_file() {
        let mut r = Rig::new();
        r.run("db.stats");
        let file = r.path("a.toml");
        r.run(&format!("save {file}"));
        r.run(&format!("save {file}"));
        let names: Vec<String> = std::fs::read_dir(r.dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n != "run")
            .collect();
        assert_eq!(names, ["a.toml"]);
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(Flow::parse(&text, &file, &r.reg).is_ok());
    }
}
