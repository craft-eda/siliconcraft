//! The `sc` command line.
//!
//! The command tree is generated from the registry (see [`args`]). [`run`] takes the
//! registry, the build id, the arguments and the two output streams, so tests can inject
//! all of them.

pub mod args;
#[cfg(unix)]
mod serving;
#[cfg(feature = "shell")]
mod shell;
#[cfg(feature = "tui")]
mod watch;

use std::ffi::{OsStr, OsString};
use std::io::{IsTerminal, Write};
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
use sc_worker::Workers;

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

/// The two output streams and whether the error stream uses colour.
struct Io {
    out: Box<dyn Write + Send>,
    err: Shared,
    color: bool,
}

impl Io {
    /// Prints a diagnostic to the error stream the way the terminal sink does.
    fn print(&self, d: Diagnostic) {
        let mut sink = TerminalSink::new(Box::new(self.err.clone()), self.color);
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

    /// Prints a diagnostic and gives exit code 1.
    fn fail(&self, d: Diagnostic) -> i32 {
        self.print(d);
        1
    }

    /// Writes to standard output. A failure is an `IO0002` error and exit code 1.
    fn write_out(&mut self, bytes: &[u8]) -> Result<(), i32> {
        self.out
            .write_all(bytes)
            .and_then(|()| self.out.flush())
            .map_err(|e| {
                self.fail(Diagnostic::new(
                    sc_io::IO0002,
                    format!("cannot write to standard output: {e}"),
                ))
            })
    }
}

fn text(m: &ArgMatches, id: &str) -> Option<String> {
    m.try_get_one::<String>(id).ok().flatten().cloned()
}

/// Whether `--color auto` uses colour: the error stream is a terminal and `NO_COLOR` is
/// unset or empty.
#[must_use]
pub fn color_auto(stderr_is_terminal: bool, no_color: Option<&OsStr>) -> bool {
    stderr_is_terminal && no_color.is_none_or(OsStr::is_empty)
}

/// Resolves a `--color` value (`auto`, `always` or `never`) to a flag.
fn resolve_color(choice: Option<&str>, auto: bool) -> bool {
    match choice {
        Some("always") => true,
        Some("never") => false,
        _ => auto,
    }
}

/// The value of `--color` in raw arguments, for output printed before parsing is done.
fn color_in_args(args: &[OsString]) -> Option<String> {
    let strs: Vec<&str> = args.iter().filter_map(|a| a.to_str()).collect();
    strs.iter().enumerate().find_map(|(i, a)| {
        a.strip_prefix("--color=")
            .map(str::to_owned)
            .or_else(|| (*a == "--color").then(|| strs.get(i + 1).map(|v| (*v).to_owned()))?)
    })
}

/// Runs `sc` with `args` (the first is the program name) and returns the exit code: 0 for
/// success, 1 for a failed step or an error diagnostic, 2 for a usage error.
///
/// `workers` is the result of loading the worker manifest (`Workers::from_env`, which only
/// the binary calls). An error is printed and fails the run, like an error of `prepare`; it
/// does not affect help or `sc explain`.
///
/// `color_auto` is what `--color auto` means. Standard output never carries colour except
/// for help and usage text, which follow `--color`.
///
/// This entry point never starts an interactive command: `sc watch` and `sc shell` fail with
/// `APP0405`, so a test does not depend on the terminal it runs in. [`main_with`] asks the
/// real terminal.
#[must_use]
pub fn run(
    reg: Registry,
    build: BuildId,
    workers: Result<Workers, Diagnostic>,
    color_auto: bool,
    args: Vec<OsString>,
    out: Box<dyn Write + Send>,
    err: Box<dyn Write + Send>,
) -> i32 {
    let host = Host {
        color_auto,
        help_color_auto: false,
        width: PLAIN_WIDTH,
        interactive: false,
    };
    run_on(reg, build, workers, host, args, out, err)
}

/// The line width of help text that is not written to a terminal.
const PLAIN_WIDTH: usize = 80;

/// The widest line of help text on a terminal, however wide the terminal is.
const MAX_WIDTH: usize = 100;

/// The width of the terminal on standard output, or `None` if it is not a terminal.
#[must_use]
fn terminal_width() -> Option<usize> {
    terminal_size::terminal_size_of(std::io::stdout()).map(|(w, _)| usize::from(w.0))
}

/// The width for help text: the terminal width (at most [`MAX_WIDTH`], at least 40), or
/// [`PLAIN_WIDTH`] when standard output is not a terminal.
#[must_use]
fn help_width(terminal: Option<usize>) -> usize {
    terminal.map_or(PLAIN_WIDTH, |w| w.clamp(40, MAX_WIDTH))
}

/// What the program knows about the terminal it runs in.
#[derive(Debug, Clone, Copy)]
struct Host {
    /// What `--color auto` means for standard error.
    color_auto: bool,
    /// What `--color auto` means for help text on standard output: standard output is a
    /// terminal and `NO_COLOR` is unset or empty.
    help_color_auto: bool,
    /// The line width of help text.
    width: usize,
    /// True if standard input and output are a terminal, so `sc watch` and `sc shell` may run.
    #[cfg_attr(
        not(any(feature = "tui", feature = "shell")),
        allow(dead_code, reason = "only the interactive commands read it")
    )]
    interactive: bool,
}

fn run_on(
    reg: Registry,
    build: BuildId,
    workers: Result<Workers, Diagnostic>,
    host: Host,
    args: Vec<OsString>,
    out: Box<dyn Write + Send>,
    err: Box<dyn Write + Send>,
) -> i32 {
    let color_auto = host.color_auto;
    let mut io = Io {
        out,
        err: Shared(Arc::new(Mutex::new(err))),
        color: resolve_color(color_in_args(&args).as_deref(), color_auto),
    };
    if let Some(code) = command_help_flag(&reg, &args, &host, &mut io) {
        return code;
    }
    let cmd = args::command(&reg, &build);
    let matches = match cmd.try_get_matches_from(args) {
        Ok(m) => m,
        Err(e) => {
            let rendered = if io.color {
                e.render().ansi().to_string()
            } else {
                e.render().to_string()
            };
            let written = if e.use_stderr() {
                io.err.write_all(rendered.as_bytes()).map_err(|_| 1)
            } else {
                io.write_out(rendered.as_bytes())
            };
            return written.err().unwrap_or_else(|| e.exit_code());
        }
    };
    let mut leaf = &matches;
    let mut path = Vec::new();
    while let Some((name, sub)) = leaf.subcommand() {
        path.push(name);
        leaf = sub;
    }
    io.color = resolve_color(text(leaf, "color").as_deref(), color_auto);
    let mut notes = Vec::new();
    if !build.known {
        notes.push(Diagnostic::new(
            BUILD_ID_UNKNOWN,
            format!(
                "build id unknown: this binary reports `{}` because it was built without \
                 `SC_GIT_COMMIT`; `--hermetic` rejects it",
                build.text
            ),
        ));
    }
    if path == ["explain"] {
        // No run, so no `diag.policy`: the notes print as they are.
        for n in notes {
            io.print(n);
        }
        return explain(&reg, leaf, &mut io);
    }
    if path == ["help"] {
        for n in notes {
            io.print(n);
        }
        return help_command(&reg, &build, leaf, &host, &mut io);
    }
    #[cfg(unix)]
    if path == ["serve"] || path == ["rpc-proxy"] {
        for note in notes {
            io.print(note);
        }
        return serving::run(path[0], leaf, Arc::new(reg), build, workers, &mut io);
    }
    #[cfg(feature = "tui")]
    if path == ["watch"] {
        for n in notes {
            io.print(n);
        }
        let run = required(leaf, "run");
        return match watch::watch(std::path::Path::new(&run), host.interactive) {
            Ok(()) => 0,
            Err(d) => io.fail(d),
        };
    }
    #[cfg(feature = "shell")]
    if path == ["shell"] {
        for n in notes {
            io.print(n);
        }
        return run_shell(reg, build, workers, leaf, host.interactive, &mut io);
    }
    let target = if path == ["flow", "run"] {
        Target::File(required(leaf, "file"))
    } else {
        Target::Command(path.join("."))
    };
    run_flow(reg, build, workers, leaf, &target, notes, &mut io)
}

#[cfg(feature = "shell")]
fn run_shell(
    reg: Registry,
    build: BuildId,
    workers: Result<Workers, Diagnostic>,
    leaf: &ArgMatches,
    interactive: bool,
    io: &mut Io,
) -> i32 {
    if let Some(diagnostic) = shell_option(leaf) {
        return io.fail(diagnostic);
    }
    let workers = match workers {
        Ok(workers) => workers,
        Err(diagnostic) => return io.fail(diagnostic),
    };
    let history = match (text(leaf, "history"), leaf.get_flag("no_history")) {
        (_, true) => shell::History::Off,
        (Some(file), false) => shell::History::File(PathBuf::from(file)),
        (None, false) => shell::History::Default,
    };
    match shell::shell(reg, build, workers, io, &history, interactive) {
        Ok(()) => 0,
        Err(diagnostic) => io.fail(diagnostic),
    }
}

/// The error for an option of `sc` that `sc shell` would ignore: it has no run directory,
/// no sink and no hermetic mode, so the option is refused instead.
#[cfg(feature = "shell")]
fn shell_option(m: &ArgMatches) -> Option<Diagnostic> {
    use clap::parser::ValueSource;
    ["hermetic", "set", "run_dir", "sarif"]
        .into_iter()
        .find(|id| m.value_source(id) == Some(ValueSource::CommandLine))
        .map(|id| {
            Diagnostic::new(
                sc_app::codes::SHELL_OPTION,
                format!("`--{}` does not apply to `sc shell`", id.replace('_', "-")),
            )
        })
}

/// What to run: a registry command as a one-step flow, or a flow file.
enum Target {
    Command(String),
    File(String),
}

#[allow(
    clippy::expect_used,
    reason = "clap requires the argument, so it is always present"
)]
fn required(m: &ArgMatches, id: &str) -> String {
    text(m, id).expect("clap requires this argument")
}

/// `sc <command> --help`: prints the full help of the command and returns the exit code, or
/// `None` if the arguments do not ask for it.
fn command_help_flag(reg: &Registry, args: &[OsString], host: &Host, io: &mut Io) -> Option<i32> {
    let id = help_target(reg, args)?;
    let bold = resolve_color(color_in_args(args).as_deref(), host.help_color_auto);
    let fmt = sc_app::help::Format::Text {
        width: host.width,
        bold,
    };
    let text = sc_app::help::command(reg, &id, fmt)?;
    Some(io.write_out(text.as_bytes()).err().unwrap_or(0))
}

/// The global options that take a value.
const VALUE_OPTIONS: [&str; 4] = ["--run-dir", "--set", "--sarif", "--color"];

/// The registry command whose full help `sc <command> --help` shows: `--help` is in `args`,
/// and the words before the first option of the command, global options skipped, name a
/// command. `-h` keeps the short help of the command tree.
fn help_target(reg: &Registry, args: &[OsString]) -> Option<String> {
    let strs: Vec<&str> = args
        .iter()
        .skip(1)
        .filter_map(|a| a.to_str())
        .take_while(|a| *a != "--")
        .collect();
    if !strs.contains(&"--help") {
        return None;
    }
    let mut words = Vec::new();
    let mut i = 0;
    while let Some(a) = strs.get(i).copied() {
        if VALUE_OPTIONS.contains(&a) {
            i += 2;
        } else if a == "--hermetic"
            || VALUE_OPTIONS
                .iter()
                .any(|o| a.strip_prefix(o).is_some_and(|r| r.starts_with('=')))
        {
            i += 1;
        } else if a.starts_with('-') {
            break;
        } else {
            words.push(a);
            i += 1;
        }
    }
    let id = words.join(".");
    reg.command(&id).map(|_| id)
}

/// The help of a built-in command or a group of commands, from the command tree.
fn tree_help(reg: &Registry, build: &BuildId, words: &[String]) -> Option<String> {
    let root = args::command(reg, build);
    let mut cmd = &root;
    for w in words.iter().flat_map(|w| w.split('.')) {
        cmd = cmd.find_subcommand(w)?;
    }
    let mut cmd = cmd.clone();
    cmd = cmd.bin_name(format!("sc {}", words.join(" ").replace('.', " ")));
    Some(cmd.render_long_help().to_string())
}

/// `sc help`: the commands, the knobs, or the full help of one of them.
fn help_command(reg: &Registry, build: &BuildId, m: &ArgMatches, host: &Host, io: &mut Io) -> i32 {
    use sc_app::help::{self, Format};
    let words: Vec<String> = m
        .get_many::<String>("topic")
        .into_iter()
        .flatten()
        .cloned()
        .collect();
    let bold = resolve_color(text(m, "color").as_deref(), host.help_color_auto);
    let fmt = Format::Text {
        width: host.width,
        bold,
    };
    let unknown = |what: &str| {
        Diagnostic::new(
            sc_app::codes::HELP_TOPIC_UNKNOWN,
            format!(
                "`{what}` is not a command, a knob or a built-in command; `sc help` lists the \
                 commands and `sc help knob` the knobs"
            ),
        )
    };
    let result = match words.first().map(String::as_str) {
        None => Ok(format!(
            "Usage: sc help <command>\n       sc help knob <name>\n\nThe commands. `sc help \
             <command>` shows the full help of one; `sc <command> --help` shows the same.\n\n\
             {}\nThe built-in commands `flow`, `explain` and `help` are described by `sc help \
             <name>`.\n",
            help::command_list(reg, fmt)
        )),
        Some("knob") => match words.get(1..) {
            Some([]) | None => Ok(format!(
                "The knobs. `sc help knob <name>` shows the full help of one.\n\n{}",
                help::knob_list(reg, host.width)
            )),
            Some([name]) => help::knob(reg, name, fmt).ok_or_else(|| unknown(name)),
            Some(rest) => Err(unknown(&rest.join(" "))),
        },
        Some(_) => {
            let id = words.join(".");
            help::command(reg, &id, fmt)
                .or_else(|| tree_help(reg, build, &words))
                .ok_or_else(|| unknown(&words.join(" ")))
        }
    };
    match result {
        Ok(t) => io.write_out(t.as_bytes()).err().unwrap_or(0),
        Err(d) => io.fail(d),
    }
}

fn explain(reg: &Registry, m: &ArgMatches, io: &mut Io) -> i32 {
    let code = required(m, "code");
    if let Some(info) = reg.code(&code) {
        let msg = format!("{code}: {}\n\n{}\n", info.summary, info.explanation);
        return io.write_out(msg.as_bytes()).err().unwrap_or(0);
    }
    io.fail(Diagnostic::new(
        CODE_UNKNOWN,
        format!("unknown diagnostic code `{code}`"),
    ))
}

/// Reads a flow file, or builds the one-step flow of a registry command, and runs it.
#[allow(
    clippy::expect_used,
    reason = "the command tree is built from the registry, so a parsed command exists"
)]
fn run_flow(
    reg: Registry,
    build: BuildId,
    workers: Result<Workers, Diagnostic>,
    m: &ArgMatches,
    target: &Target,
    notes: Vec<Diagnostic>,
    io: &mut Io,
) -> i32 {
    let workers = match workers {
        Ok(w) => w,
        Err(d) => return io.fail(d),
    };
    let mut set = Vec::new();
    for arg in m.get_many::<String>("set").into_iter().flatten() {
        match parse_set(arg) {
            Ok(kv) => set.push(kv),
            Err(d) => return io.fail(d),
        }
    }
    let flow = match target {
        Target::Command(id) => {
            let cmd = reg
                .command(id)
                .expect("a parsed subcommand names a registry command");
            let params = match args::params_from_matches(&cmd.params_schema(), m) {
                Ok(p) => p,
                Err(d) => return io.fail(d),
            };
            let path = match StepPath::parse(id) {
                Ok(p) => p,
                Err(d) => return io.fail(d),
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
                    return io.fail(Diagnostic::new(
                        sc_io::IO0002,
                        format!("cannot read flow file `{file}`: {e}"),
                    ));
                }
            };
            match Flow::parse(&text, file, &reg) {
                Ok(f) => f,
                Err(d) => return io.fail(d),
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
            workers,
        },
        run_dir: text(m, "run_dir").map(PathBuf::from),
        input_run: text(m, "input_run").map(PathBuf::from),
        sarif: text(m, "sarif").map(PathBuf::from),
        terminal: Some((Box::new(io.err.clone()), io.color)),
        notes,
    };
    match execute(Arc::new(reg), inv) {
        Ok(report) => {
            // A single command prints its output. A flow prints with `--print-output` the
            // output of the last step that ran (`--to` ends a run early), and nothing if that
            // step produced none (it failed or is disabled), never the output of an earlier step.
            let print_output = m
                .try_get_one::<bool>("print_output")
                .ok()
                .flatten()
                .copied()
                .unwrap_or(false);
            let last = report.outputs.last().filter(|(step, _)| {
                matches!(target, Target::Command(_))
                    || (print_output && report.steps.last().is_some_and(|(last, _)| last == step))
            });
            if let Some((_, value)) = last
                && let Ok(pretty) = serde_json::to_string_pretty(value)
                && let Err(code) = io.write_out(format!("{pretty}\n").as_bytes())
            {
                return code;
            }
            i32::from(!report.ok)
        }
        Err(d) => io.fail(d),
    }
}

/// Runs `sc` with the standard registry and the given build id. `--color auto` uses colour
/// if standard error is a terminal and `NO_COLOR` is unset or empty.
#[must_use]
pub fn main_with(
    build: BuildId,
    workers: Result<Workers, Diagnostic>,
    args: Vec<OsString>,
    out: Box<dyn Write + Send>,
    err: Box<dyn Write + Send>,
) -> i32 {
    let no_color = std::env::var_os("NO_COLOR");
    let auto = color_auto(std::io::stderr().is_terminal(), no_color.as_deref());
    let terminal = terminal_width();
    match Registry::standard(&build) {
        Ok(reg) => {
            let host = Host {
                color_auto: auto,
                help_color_auto: color_auto(terminal.is_some(), no_color.as_deref()),
                width: help_width(terminal),
                interactive: std::io::stdin().is_terminal() && std::io::stdout().is_terminal(),
            };
            run_on(reg, build, workers, host, args, out, err)
        }
        Err(d) => {
            let io = Io {
                out,
                err: Shared(Arc::new(Mutex::new(err))),
                color: auto,
            };
            io.fail(d)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn help_width_follows_the_terminal_and_is_80_otherwise() {
        assert_eq!(help_width(None), PLAIN_WIDTH);
        assert_eq!(help_width(Some(60)), 60);
        assert_eq!(help_width(Some(300)), MAX_WIDTH);
        assert_eq!(help_width(Some(10)), 40);
    }
}
