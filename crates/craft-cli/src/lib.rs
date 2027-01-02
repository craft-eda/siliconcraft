//! The `siliconcraft` command line.
//!
//! The command tree is generated from the registry (see [`args`]). [`run`](fn@run) takes the
//! registry, the build id, the arguments and the two output streams, so tests can inject
//! all of them.
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

pub mod args;
pub mod endview;
mod fold;
mod highlight;
pub mod loopview;
pub mod plain;
mod run;
mod serve;
pub mod snippet;
mod tiles;
#[cfg(feature = "tui")]
mod tui;
pub mod view;
#[cfg(feature = "tui")]
mod watch;

use std::ffi::{OsStr, OsString};
use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use crate::plain::item_text;
use crate::run::{PrintOutput, run_plain};
use crate::snippet::Snippets;
use crate::view::HistoryItem;
use clap::ArgMatches;
use craft_api::diag::Diagnostic;
use sc_app::codes::{BUILD_ID_UNKNOWN, CODE_UNKNOWN};
use sc_app::flow::{Flow, Step, StepPath};
use sc_app::prepare::RunOptions;
use sc_app::run::Invocation;

use craft_cmd_base::BuildId;
use craft_worker::Workers;
use sc_app::Registry;

/// The error stream, shared by the plain output and the code that prints diagnostics.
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
    /// Prints a diagnostic to the error stream the way plain output does.
    fn print(&self, d: Diagnostic) {
        let item = HistoryItem::Diag(Box::new(d));
        let text = item_text(&item, self.color, &mut Snippets::new());
        // If the error stream itself fails, there is nowhere left to report it.
        let _ = self.err.clone().write_all(text.as_bytes());
    }

    /// A printer of diagnostics that other threads can call.
    fn printer(&self) -> impl Fn(Diagnostic) + Send + Sync + 'static {
        let (err, color) = (self.err.clone(), self.color);
        move |d| {
            let item = HistoryItem::Diag(Box::new(d));
            let text = item_text(&item, color, &mut Snippets::new());
            let _ = err.clone().write_all(text.as_bytes());
        }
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
                    craft_format::IO0002,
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

/// Runs `siliconcraft` with `args` (the first is the program name) and returns the exit code: 0 for
/// success, 1 for a failed step or an error diagnostic, 2 for a usage error.
///
/// `workers` is the result of loading the worker manifest (`Workers::from_env`, which only
/// the binary calls). An error is printed and fails the run, like an error of `prepare`; it
/// does not affect help or `siliconcraft explain`.
///
/// `color_auto` is what `--color auto` means. Standard output never carries colour except
/// for help and usage text, which follow `--color`.
///
/// This entry point never starts an interactive command: `siliconcraft watch`, `siliconcraft run` without a flow
/// and `siliconcraft run -i` fail with `APP0405`, so a test does not depend on the terminal it runs in,
/// and `siliconcraft run FLOW` without `--run-dir` writes no run directory. [`main_with`] asks the real
/// terminal and numbers the run directories under `./.sc/runs`.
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
        runs: None,
        process: false,
    };
    run_on(reg, build, workers, &host, args, out, err)
}

/// The line width of help text that is not written to a terminal.
const PLAIN_WIDTH: usize = 80;

/// The widest line of help text on a terminal, however wide the terminal is.
const MAX_WIDTH: usize = 100;

/// The width of the terminal on standard output, or `None` if it is not a terminal.
#[must_use]
pub(crate) fn terminal_width() -> Option<usize> {
    terminal_size::terminal_size_of(std::io::stdout()).map(|(w, _)| usize::from(w.0))
}

/// The width for help text: the terminal width (at most [`MAX_WIDTH`], at least 40), or
/// [`PLAIN_WIDTH`] when standard output is not a terminal.
#[must_use]
pub(crate) fn help_width(terminal: Option<usize>) -> usize {
    terminal.map_or(PLAIN_WIDTH, |w| w.clamp(40, MAX_WIDTH))
}

/// What the program knows about the terminal it runs in.
#[derive(Debug, Clone)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent facts of the host, each read on its own"
)]
struct Host {
    /// What `--color auto` means for standard error.
    color_auto: bool,
    /// What `--color auto` means for help text on standard output: standard output is a
    /// terminal and `NO_COLOR` is unset or empty.
    help_color_auto: bool,
    /// The line width of help text.
    width: usize,
    /// True if standard input and output are a terminal, so `siliconcraft watch` and an interactive
    /// `siliconcraft run` may run.
    interactive: bool,
    /// Where `siliconcraft run` numbers its run directories when `--run-dir` is not given; none in
    /// the injected entry point, which then writes no run directory.
    runs: Option<PathBuf>,
    /// True for the real process (`main_with`): `siliconcraft run` may install signal handlers and a
    /// panic hook. False in the injected entry point, so tests keep the handlers of the test
    /// process.
    #[cfg_attr(
        not(feature = "tui"),
        allow(dead_code, reason = "only the terminal UI installs handlers")
    )]
    process: bool,
}

fn run_on(
    reg: Registry,
    build: BuildId,
    workers: Result<Workers, Diagnostic>,
    host: &Host,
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
    if let Some(code) = command_help_flag(&reg, &args, host, &mut io) {
        return code;
    }
    let cmd = args::command(&reg, &build);
    let line = args.clone();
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
    let leaf = &args::Leaf::new(leaf, &reg, &build, &line);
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
        return help_command(&reg, &build, leaf, host, &mut io);
    }
    if path == ["serve"] {
        for n in notes {
            io.print(n);
        }
        return serve::serve(reg, leaf, &build, workers, &mut io);
    }
    if path == ["tiles", "stats"] {
        for n in notes {
            io.print(n);
        }
        return tiles::stats(leaf, &mut io);
    }
    if path == ["tiles", "build"] {
        for n in notes {
            io.print(n);
        }
        return tiles::build(leaf, &mut io);
    }
    #[cfg(feature = "tui")]
    if path == ["watch"] {
        for n in notes {
            io.print(n);
        }
        let run = required(leaf, "run");
        return match watch::watch(&reg, std::path::Path::new(&run), host.interactive) {
            Ok(code) => code,
            Err(d) => io.fail(d),
        };
    }
    if path == ["run"] {
        return run::run(reg, build, workers, leaf, host, notes, &mut io);
    }
    run_command(reg, build, workers, leaf, &path.join("."), notes, &mut io)
}

#[allow(
    clippy::expect_used,
    reason = "clap requires the argument, so it is always present"
)]
fn required(m: &ArgMatches, id: &str) -> String {
    text(m, id).expect("clap requires this argument")
}

/// `siliconcraft <command> --help`: prints the full help of the command and returns the exit code, or
/// `None` if the arguments do not ask for it.
fn command_help_flag(reg: &Registry, args: &[OsString], host: &Host, io: &mut Io) -> Option<i32> {
    let id = help_target(reg, args)?;
    let bold = resolve_color(color_in_args(args).as_deref(), host.help_color_auto);
    let fmt = sc_app::help::Format::Text {
        width: host.width,
        bold,
        color: bold,
    };
    let text = sc_app::help::command(reg, &id, fmt)?;
    Some(io.write_out(text.as_bytes()).err().unwrap_or(0))
}

/// The global options that take a value.
const VALUE_OPTIONS: [&str; 5] = ["--run-dir", "--set", "--sarif", "--color", "--trace"];

/// The registry command whose full help `siliconcraft <command> --help` shows: `--help` is in `args`,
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
    cmd = cmd.bin_name(format!(
        "siliconcraft {}",
        words.join(" ").replace('.', " ")
    ));
    Some(cmd.render_long_help().to_string())
}

/// `siliconcraft help`: the commands, the knobs, or the full help of one of them.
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
        color: bold,
    };
    let unknown = |what: &str| {
        Diagnostic::new(
            sc_app::codes::HELP_TOPIC_UNKNOWN,
            format!(
                "`{what}` is not a command, a knob, a pass or a built-in command; `siliconcraft help` lists the \
                 commands, `siliconcraft help knob` the knobs and `siliconcraft help pass` the passes"
            ),
        )
    };
    let result = match words.first().map(String::as_str) {
        None => Ok(format!(
            "Usage: siliconcraft help <command>\n       siliconcraft help knob <name>\n       siliconcraft help pass <name>\n\nThe commands. `siliconcraft help \
             <command>` shows the full help of one; `siliconcraft <command> --help` shows the same.\n\n\
             {}\nThe built-in commands `run`, `watch`, `explain` and `help` are described by \
             `siliconcraft help <name>`.\n",
            help::command_list(reg, fmt)
        )),
        Some("knob") => match words.get(1..) {
            Some([]) | None => Ok(format!(
                "The knobs. `siliconcraft help knob <name>` shows the full help of one.\n\n{}",
                help::knob_list(reg, host.width)
            )),
            Some([name]) => help::knob(reg, name, fmt).ok_or_else(|| unknown(name)),
            Some(rest) => Err(unknown(&rest.join(" "))),
        },
        Some("pass") if words.len() == 1 => Ok(format!(
            "The passes that a step can name in its `pipeline` key. `siliconcraft help pass <name>` \
             shows the full help of one.\n\n{}",
            help::pass_list(fmt)
        )),
        Some("pass") if words.len() == 2 && help::pass_names().contains(&words[1].as_str()) => {
            help::pass(reg, &words[1], fmt).ok_or_else(|| unknown(&words[1]))
        }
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

/// Builds the one-step flow of a registry command and runs it with plain output.
#[allow(
    clippy::expect_used,
    reason = "the command tree is built from the registry, so a parsed command exists"
)]
fn run_command(
    reg: Registry,
    build: BuildId,
    workers: Result<Workers, Diagnostic>,
    m: &args::Leaf<'_>,
    id: &str,
    notes: Vec<Diagnostic>,
    io: &mut Io,
) -> i32 {
    let workers = match workers {
        Ok(w) => w,
        Err(d) => return io.fail(d),
    };
    let set = match run::sets(m) {
        Ok(s) => s,
        Err(d) => return io.fail(d),
    };
    let trace = match run::trace_filter(m, text(m, "run_dir").is_some()) {
        Ok(t) => t,
        Err(d) => return io.fail(d),
    };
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
    let flow = Flow {
        knobs: toml::Table::new(),
        steps: vec![Step {
            path,
            command: id.to_owned(),
            params,
            knobs: toml::Table::new(),
            pipeline: None,
            enabled: true,
            input: None,
            pre: Vec::new(),
            post: Vec::new(),
        }],
    };
    let inv = Invocation {
        flow,
        opts: RunOptions {
            from: None,
            to: None,
            set,
            hermetic: m.get_flag("hermetic"),
            python: false,
            build,
            workers,
        },
        run_dir: text(m, "run_dir").map(PathBuf::from),
        input_run: None,
        sarif: text(m, "sarif").map(PathBuf::from),
        notes,
    };
    run_plain(reg, inv, trace.as_deref(), PrintOutput::Always, io)
}

/// Runs `siliconcraft` with the standard registry and the given build id. `--color auto` uses colour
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
                runs: Some(PathBuf::from(run::RUNS)),
                process: true,
            };
            run_on(reg, build, workers, &host, args, out, err)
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

/// The folder of this crate, read at run time: `env!` keeps the path of the worktree whose build
/// was cloned for a new worktree (`cargo xtask ci` checks that tests do not use it).
#[cfg(all(test, feature = "tui"))]
pub(crate) fn manifest_dir() -> &'static str {
    static DIR: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        std::env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| {
            panic!("CARGO_MANIFEST_DIR is not set: run the tests with cargo test or nextest")
        })
    })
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
