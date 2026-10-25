//! The `sc` command line.
//!
//! The command tree is generated from the registry (see [`args`]). [`run`] takes the
//! registry, the build id, the arguments and the two output streams, so tests can inject
//! all of them.

pub mod args;

use std::ffi::OsString;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use clap::ArgMatches;
use sc_api::diag::Diagnostic;
use sc_api::event::{Event, EventBody};
use sc_app::codes::{BUILD_ID_UNKNOWN, CODE_UNKNOWN};
use sc_app::flow::{Flow, Step, StepPath};
use sc_app::prepare::RunOptions;
use sc_app::resolve::parse_set;
use sc_app::run::{Invocation, execute};
use sc_app::sink::Sink;
use sc_app::sink::terminal::TerminalSink;
use sc_app::{BuildId, Registry};

/// The build id of this binary: the package version with the source commit.
///
/// This is the only place that reads `SC_GIT_COMMIT` and `SC_GIT_DIRTY`. Without them the id
/// is `<version>+unknown`.
#[must_use]
pub fn build_id() -> BuildId {
    BuildId::from_parts(
        env!("CARGO_PKG_VERSION"),
        option_env!("SC_GIT_COMMIT"),
        option_env!("SC_GIT_DIRTY") == Some("1"),
    )
}

/// The error stream, shared by the terminal sink and the code that prints diagnostics.
#[derive(Clone)]
struct Shared(Arc<Mutex<Box<dyn Write + Send>>>);

impl Write for Shared {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self.0.lock() {
            Ok(mut w) => w.write(buf),
            Err(poisoned) => poisoned.into_inner().write(buf),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self.0.lock() {
            Ok(mut w) => w.flush(),
            Err(poisoned) => poisoned.into_inner().flush(),
        }
    }
}

/// Prints a diagnostic to `err` the way the terminal sink does.
fn print(err: &Shared, d: Diagnostic) {
    let mut sink = TerminalSink::new(Box::new(err.clone()), false);
    let event = Event {
        step: String::new(),
        body: EventBody::Diagnostic {
            task: None,
            seq: 0,
            diagnostic: Box::new(d),
        },
    };
    // If the error stream itself fails, there is nowhere left to report it.
    let _ = sink.events(&[event]);
}

fn text(m: &ArgMatches, id: &str) -> Option<String> {
    m.try_get_one::<String>(id).ok().flatten().cloned()
}

/// Runs `sc` with `args` (the first is the program name) and returns the exit code: 0 for
/// success, 1 for a failed step or an error diagnostic, 2 for a usage error.
#[must_use]
pub fn run(
    reg: Registry,
    build: BuildId,
    args: Vec<OsString>,
    mut out: Box<dyn Write + Send>,
    err: Box<dyn Write + Send>,
) -> i32 {
    let err = Shared(Arc::new(Mutex::new(err)));
    let cmd = args::command(&reg, &build);
    let matches = match cmd.try_get_matches_from(args) {
        Ok(m) => m,
        Err(e) => {
            let rendered = e.render().to_string();
            let _ = if e.use_stderr() {
                err.clone().write_all(rendered.as_bytes())
            } else {
                out.write_all(rendered.as_bytes())
            };
            return e.exit_code();
        }
    };
    if !build.known {
        print(
            &err,
            Diagnostic::note(
                BUILD_ID_UNKNOWN,
                format!(
                    "build id unknown: this binary reports `{}` because it was built without \
                     `SC_GIT_COMMIT`; `--hermetic` rejects it",
                    build.text
                ),
            ),
        );
    }
    let mut leaf = &matches;
    let mut path = Vec::new();
    while let Some((name, sub)) = leaf.subcommand() {
        path.push(name);
        leaf = sub;
    }
    if path == ["explain"] {
        return explain(&reg, leaf, &mut out, &err);
    }
    let target = if path == ["flow", "run"] {
        Target::File(text(leaf, "file").unwrap_or_default())
    } else {
        Target::Command(path.join("."))
    };
    run_flow(reg, build, leaf, &target, &mut out, &err)
}

/// What to run: a registry command as a one-step flow, or a flow file.
enum Target {
    Command(String),
    File(String),
}

fn explain(reg: &Registry, m: &ArgMatches, out: &mut Box<dyn Write + Send>, err: &Shared) -> i32 {
    let code = text(m, "code").unwrap_or_default();
    if let Some(info) = reg.code(&code) {
        let r = writeln!(out, "{code}: {}\n\n{}", info.summary, info.explanation);
        return i32::from(r.is_err());
    }
    print(
        err,
        Diagnostic::error(CODE_UNKNOWN, format!("unknown diagnostic code `{code}`")),
    );
    1
}

/// Reads a flow file, or builds the one-step flow of a registry command, and runs it.
fn run_flow(
    reg: Registry,
    build: BuildId,
    m: &ArgMatches,
    target: &Target,
    out: &mut Box<dyn Write + Send>,
    err: &Shared,
) -> i32 {
    let fail = |d: Diagnostic| {
        print(err, d);
        1
    };
    let mut set = Vec::new();
    for arg in m.get_many::<String>("set").into_iter().flatten() {
        match parse_set(arg) {
            Ok(kv) => set.push(kv),
            Err(d) => return fail(d),
        }
    }
    let flow = match target {
        Target::Command(id) => {
            let Some(cmd) = reg.command(id) else {
                return fail(Diagnostic::error(
                    CODE_UNKNOWN,
                    format!("unknown command `{id}`"),
                ));
            };
            let params = match args::params_from_matches(&cmd.params_schema(), m) {
                Ok(p) => p,
                Err(d) => return fail(d),
            };
            let path = match StepPath::parse(id) {
                Ok(p) => p,
                Err(d) => return fail(d),
            };
            Flow {
                knobs: toml::Table::new(),
                steps: vec![Step {
                    path,
                    command: id.clone(),
                    params,
                    knobs: toml::Table::new(),
                    enabled: true,
                    input: None,
                    pre: Vec::new(),
                    post: Vec::new(),
                }],
            }
        }
        Target::File(file) => {
            let text = match std::fs::read_to_string(file) {
                Ok(t) => t,
                Err(e) => {
                    return fail(Diagnostic::error(
                        sc_io::IO0002,
                        format!("cannot read flow file `{file}`: {e}"),
                    ));
                }
            };
            match Flow::parse(&text, file, &reg) {
                Ok(f) => f,
                Err(d) => return fail(d),
            }
        }
    };
    let inv = Invocation {
        flow,
        opts: RunOptions {
            from: text(m, "from"),
            to: text(m, "to"),
            set,
            hermetic: m.get_flag("hermetic"),
            python: false,
            build,
        },
        run_dir: text(m, "run_dir").map(PathBuf::from),
        input_run: text(m, "input_run").map(PathBuf::from),
        sarif: text(m, "sarif").map(PathBuf::from),
        terminal: Some((Box::new(err.clone()), false)),
    };
    match execute(Arc::new(reg), inv) {
        Ok(report) => {
            if matches!(target, Target::Command(_))
                && let Some((_, value)) = report.outputs.last()
                && let Ok(pretty) = serde_json::to_string_pretty(value)
            {
                let _ = writeln!(out, "{pretty}");
            }
            i32::from(!report.ok)
        }
        Err(d) => fail(d),
    }
}

/// Runs `sc` with the registry and build id of this binary.
#[must_use]
pub fn main_with(
    args: Vec<OsString>,
    out: Box<dyn Write + Send>,
    err: Box<dyn Write + Send>,
) -> i32 {
    let build = build_id();
    match Registry::standard(&build) {
        Ok(reg) => run(reg, build, args, out, err),
        Err(d) => {
            print(&Shared(Arc::new(Mutex::new(err))), d);
            1
        }
    }
}
