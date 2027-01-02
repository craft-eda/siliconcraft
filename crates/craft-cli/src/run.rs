//! `siliconcraft run`, the entry point for flows and the interactive session, and the plain run that
//! `siliconcraft <command>` shares.
//!
//! - `siliconcraft run FLOW` runs the flow and exits with its status. With a terminal (and the `tui`
//!   feature) the run is drawn live; otherwise its result lines are printed as plain text.
//! - `siliconcraft run` (no flow) is the interactive session; `siliconcraft run -i FLOW` runs the flow first.
//!   Both need a terminal (`APP0405`).
//!
//! Every mode writes a run directory: `--run-dir`, else the next number under
//! `./.sc/runs/` ([`Host::runs`]; the injected entry point [`crate::run`](fn@crate::run) has none, so tests
//! write no directory of their own unless they ask).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use clap::ArgMatches;
use craft_api::diag::Diagnostic;
use craft_cmd_base::BuildId;
use craft_cmd_base::parse_set;
use craft_worker::Workers;
use sc_app::Registry;
use sc_app::codes::{FLOW_EMPTY, NO_TERMINAL, SCRIPT_FOLDER_NO_SCRIPT, TRACE_NO_RUN_DIR};
use sc_app::flow::Flow;
use sc_app::prepare::RunOptions;
use sc_app::run::{Invocation, open_execution_live};
use sc_app::session::CancelHandle;

use crate::args::Leaf;
use crate::plain::PlainOut;
use crate::view::View;
use crate::{Host, Io, text};

/// The folder under the working directory where `siliconcraft run` numbers its run directories.
pub const RUNS: &str = ".sc/runs";

/// Claims the next free run directory under `base`: one past the highest three-digit (or
/// longer) number there, created with `create_dir`, so two runs never get the same one.
///
/// # Errors
/// `IO0002` if `base` cannot be read or created.
pub fn claim_next(base: &Path) -> Result<PathBuf, Diagnostic> {
    let io = |what: &str, p: &Path, e: &std::io::Error| {
        Diagnostic::new(
            craft_format::IO0002,
            format!("cannot {what} `{}`: {e}", p.display()),
        )
    };
    std::fs::create_dir_all(base).map_err(|e| io("create", base, &e))?;
    let mut n = std::fs::read_dir(base)
        .map_err(|e| io("read", base, &e))?
        .filter_map(|e| e.ok()?.file_name().to_str()?.parse::<u32>().ok())
        .max()
        .unwrap_or(0);
    loop {
        n = n.checked_add(1).ok_or_else(|| {
            Diagnostic::new(
                craft_format::IO0002,
                format!("no free run number in `{}`", base.display()),
            )
        })?;
        let dir = base.join(format!("{n:03}"));
        match std::fs::create_dir(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(io("create", &dir, &e)),
        }
    }
}

/// Removes `dir` if it is an empty folder, so a run that failed its checks leaves no default
/// run directory behind.
fn remove_if_empty(dir: &Path) {
    if std::fs::read_dir(dir).is_ok_and(|mut d| d.next().is_none()) {
        let _ = std::fs::remove_dir(dir);
    }
}

/// The trace filter of a run, checked before any directory is claimed. An explicit
/// `--trace` must parse (`APP0415`) and needs a run directory (`APP0417`). `SC_LOG` is read
/// only when the run has a run directory (`has_run_dir`); then it must parse too. Without
/// one it is ignored, whatever it holds.
///
/// # Errors
/// `APP0415` and `APP0417` as above.
pub(crate) fn trace_filter(
    m: &ArgMatches,
    has_run_dir: bool,
) -> Result<Option<String>, Diagnostic> {
    let explicit = sc_app::trace::resolve_filter(text(m, "trace").as_deref(), None);
    if let Some(f) = &explicit {
        sc_app::trace::parse_filter(f)?;
        if !has_run_dir {
            return Err(Diagnostic::new(
                TRACE_NO_RUN_DIR,
                "`--trace` is given, but this run writes no run directory for `trace.log`; \
                 give `--run-dir`",
            ));
        }
        return Ok(explicit);
    }
    if !has_run_dir {
        return Ok(None);
    }
    let env = std::env::var(sc_app::trace::LOG_ENV).ok();
    let filter = sc_app::trace::resolve_filter(None, env.as_deref());
    if let Some(f) = &filter {
        sc_app::trace::parse_filter(f)?;
    }
    Ok(filter)
}

/// What a plain run prints on standard output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PrintOutput {
    /// The output of the last step, if it has one (a single command).
    Always,
    /// The output of the last step only if it is the last step of the flow that ran and
    /// `--print-output` was given.
    #[cfg_attr(
        feature = "tui",
        allow(
            dead_code,
            reason = "the terminal UI prints the output of a flow itself"
        )
    )]
    Flag(bool),
}

/// Runs `inv` with plain output: the sinks of the run, `stream.jsonl`, the trace and the plain
/// lines on standard error, then the output of the last step on standard output. The exit
/// code is 1 for a failed step or an error.
pub(crate) fn run_plain(
    reg: Registry,
    inv: Invocation,
    trace: Option<&str>,
    print: PrintOutput,
    io: &mut Io,
) -> i32 {
    let flow = inv.flow.clone();
    let opts = inv.opts.clone();
    let root = inv.run_dir.clone();
    let plain = PlainOut::new(io.err.clone(), io.color, View::new(&reg));
    let opened = open_execution_live(
        Arc::new(reg),
        inv,
        vec![Box::new(plain)],
        Vec::new(),
        CancelHandle::default(),
    );
    let (mut session, mut run, live) = match opened {
        Ok(o) => o,
        Err(d) => return io.fail(d),
    };
    // The phase layer is part of every registry that `trace` builds; a run with a run directory
    // installs one even without a trace filter.
    let installed = match (trace, &root) {
        (Some(filter), Some(root)) => {
            sc_app::trace::init_subscriber(Some(filter), Some(&root.join("trace.log")), false)
        }
        (None, Some(_)) => sc_app::trace::init_subscriber(None, None, false),
        _ => Ok(()),
    };
    if let Err(d) = installed {
        let _ = run.finish();
        return io.fail(d);
    }
    if root.is_some() {
        sc_app::phases::begin_run(root.as_deref());
    }
    let report = match run.take_checked() {
        Some(p) => session.run_in_prepared(&mut run, &flow, &p, &opts),
        None => session.run_in(&mut run, &flow, &opts),
    };
    // A phases.json that cannot be written is a warning: the file is a measurement.
    if let Err(w) = sc_app::phases::write_run(root.as_deref()) {
        io.print(w);
    }
    let finished = run.finish();
    if let Some(note) = live.as_ref().and_then(|w| w.capped()) {
        io.print(note);
    }
    let report = match (report, finished) {
        (Ok(r), Ok(())) => r,
        (Err(d), _) | (Ok(_), Err(d)) => return io.fail(d),
    };
    // A single command prints its output. A flow prints with `--print-output` the output
    // of the last step that ran (`--to` ends a run early), and nothing if that step produced
    // none (it failed or is disabled), never the output of an earlier step.
    let last = report.outputs.last().filter(|(step, _)| match print {
        PrintOutput::Always => true,
        PrintOutput::Flag(on) => on && report.steps.last().is_some_and(|(last, _)| last == step),
    });
    if let Some((_, value)) = last
        && let Ok(pretty) = serde_json::to_string_pretty(value)
        && let Err(code) = io.write_out(format!("{pretty}\n").as_bytes())
    {
        return code;
    }
    i32::from(!report.ok)
}

/// The run option of TOML flows given with a flow script, if any (`APP1302`).
fn script_option(m: &ArgMatches, interactive: bool) -> Option<Diagnostic> {
    for (id, option) in [
        ("from", "--from"),
        ("to", "--to"),
        ("input_run", "--input-run"),
    ] {
        if text(m, id).is_some() {
            return Some(sc_app::script::flow_option(option));
        }
    }
    interactive.then(|| sc_app::script::flow_option("-i"))
}

/// The folders of `--library-folder`, in the order given.
fn library_folders(m: &ArgMatches) -> Vec<PathBuf> {
    m.get_many::<String>("library_folder")
        .into_iter()
        .flatten()
        .map(PathBuf::from)
        .collect()
}

/// `--library-folder` given to a run without a flow script, if so (`APP1333`).
fn folder_without_script(m: &ArgMatches) -> Option<Diagnostic> {
    let folder = library_folders(m).into_iter().next()?;
    Some(Diagnostic::new(
        SCRIPT_FOLDER_NO_SCRIPT,
        format!(
            "`--library-folder {}` is for a flow script, and this run has none",
            folder.display()
        ),
    ))
}

/// `siliconcraft run SCRIPT`: a run option of TOML flows is `APP1302`; else the script runs.
#[allow(
    clippy::too_many_arguments,
    clippy::needless_pass_by_value,
    reason = "the parts of `siliconcraft run`, as for a flow"
)]
fn run_script(
    reg: Registry,
    build: BuildId,
    workers: Result<Workers, Diagnostic>,
    m: &Leaf<'_>,
    host: &Host,
    notes: Vec<Diagnostic>,
    file: &str,
    io: &mut Io,
) -> i32 {
    let interactive = m
        .try_get_one::<bool>("interactive")
        .ok()
        .flatten()
        .copied()
        .unwrap_or(false);
    if let Some(d) = script_option(m, interactive) {
        return io.fail(d);
    }
    run_tcl(reg, build, workers, m, host, notes, file, io)
}

/// Runs the Tcl flow script `file` through [`start`], like a flow. The exit code is 1 if an error
/// ended the script, else 0: a failed call that the script caught does not fail the run.
#[allow(
    clippy::too_many_arguments,
    clippy::needless_pass_by_value,
    reason = "the parts of `siliconcraft run`, as for a flow"
)]
fn run_tcl(
    reg: Registry,
    build: BuildId,
    workers: Result<Workers, Diagnostic>,
    m: &Leaf<'_>,
    host: &Host,
    notes: Vec<Diagnostic>,
    file: &str,
    io: &mut Io,
) -> i32 {
    let workers = match workers {
        Ok(w) => w,
        Err(d) => return io.fail(d),
    };
    let no_phases = m
        .try_get_one::<bool>("no_phases")
        .ok()
        .flatten()
        .copied()
        .unwrap_or(false);
    sc_app::phases::set_enabled(!no_phases);
    let set = match sets(m) {
        Ok(s) => s,
        Err(d) => return io.fail(d),
    };
    let has_run_dir = text(m, "run_dir").is_some() || host.runs.is_some();
    let trace = match trace_filter(m, has_run_dir) {
        Ok(t) => t,
        Err(d) => return io.fail(d),
    };
    let (run_dir, claimed) = match (text(m, "run_dir"), &host.runs) {
        (Some(d), _) => (Some(PathBuf::from(d)), false),
        (None, Some(base)) => match claim_next(base) {
            Ok(d) => (Some(d), true),
            Err(d) => return io.fail(d),
        },
        (None, None) => (None, false),
    };
    let inv = sc_app::script::ScriptInvocation {
        script: PathBuf::from(file),
        libraries: library_folders(m),
        opts: RunOptions {
            from: None,
            to: None,
            set,
            hermetic: m.get_flag("hermetic"),
            python: false,
            build,
            workers,
        },
        run_dir: run_dir.clone(),
        sarif: text(m, "sarif").map(PathBuf::from),
        notes,
        limits: sc_app::script::ScriptLimits::default(),
    };
    let print = m.get_flag("print_output");
    let code = start(reg, Front::Script(inv), false, print, trace, host, io);
    if claimed && let Some(d) = &run_dir {
        remove_if_empty(d);
    }
    code
}

/// What drives a session: the steps of a TOML flow or a script. Everything after that (the
/// output, the run directory, the exit code, the signals) is the same for both.
pub(crate) enum Front {
    Flow(Invocation),
    Script(sc_app::script::ScriptInvocation),
}

impl Front {
    #[cfg(feature = "tui")]
    fn build(&self) -> BuildId {
        match self {
            Front::Flow(i) => i.opts.build.clone(),
            Front::Script(i) => i.opts.build.clone(),
        }
    }
}

/// How a run shows its progress.
#[cfg(any(feature = "tui", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Output {
    /// The live view on the terminal.
    Drawn,
    /// Plain lines.
    Plain,
}

/// The one choice of output for every front end: drawn when the host is a terminal (standard
/// input and output) and the scroll region probe passes (`regions`, run only then); plain
/// otherwise. The build without the terminal UI is always plain and asks nothing.
#[cfg(any(feature = "tui", test))]
pub(crate) fn output_mode(host: &Host, regions: impl FnOnce() -> bool) -> Output {
    if host.interactive && regions() {
        Output::Drawn
    } else {
        Output::Plain
    }
}

/// The output of the last call of a script as the JSON text `--print-output` prints (none if
/// that call produced none, also when it was refused or its step could not start).
pub(crate) fn last_output_text(report: &sc_app::script::ScriptReport) -> Option<String> {
    let (_, value) = report.last_output.as_ref()?;
    serde_json::to_string_pretty(value)
        .ok()
        .map(|p| format!("{p}\n"))
}

#[cfg(not(feature = "tui"))]
/// SIGINT and SIGTERM of a script run: the first cancels the running command (the script then
/// stops with `APP1317`, and a step that keeps what it reached, like `route.detailed`, writes
/// it first), the next one leaves at once with `128 + signal`. One small thread turns the flags
/// into the cancel; it lives as long as the process. Returns the first signal (0 before one).
///
/// # Errors
/// `IO0002` when a handler or the thread cannot start.
fn cancel_on_signals(
    cancel: &CancelHandle,
) -> Result<Arc<std::sync::atomic::AtomicI32>, Diagnostic> {
    use signal_hook::consts::{SIGINT, SIGTERM};
    use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
    let err = |e: std::io::Error| {
        Diagnostic::new(
            craft_format::IO0002,
            format!("cannot install the signal handlers: {e}"),
        )
    };
    let flags = [
        (SIGINT, Arc::new(AtomicBool::new(false))),
        (SIGTERM, Arc::new(AtomicBool::new(false))),
    ];
    for (sig, flag) in &flags {
        signal_hook::flag::register(*sig, Arc::clone(flag)).map_err(err)?;
    }
    let first = Arc::new(AtomicI32::new(0));
    let (seen, cancel) = (Arc::clone(&first), cancel.clone());
    std::thread::Builder::new()
        .name("sc-run-signals".into())
        .spawn(move || {
            loop {
                for (sig, flag) in &flags {
                    if flag.swap(false, Ordering::SeqCst) {
                        if seen.load(Ordering::SeqCst) != 0 {
                            std::process::exit(128 + sig);
                        }
                        seen.store(*sig, Ordering::SeqCst);
                        cancel.request();
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        })
        .map_err(err)?;
    Ok(first)
}

/// The `--set` values of `m`.
pub(crate) fn sets(m: &Leaf<'_>) -> Result<Vec<(String, craft_api::knob::KnobValue)>, Diagnostic> {
    m.set.iter().map(|a| parse_set(a)).collect()
}

/// `siliconcraft run`.
pub(crate) fn run(
    reg: Registry,
    build: BuildId,
    workers: Result<Workers, Diagnostic>,
    m: &Leaf<'_>,
    host: &Host,
    notes: Vec<Diagnostic>,
    io: &mut Io,
) -> i32 {
    let file = text(m, "flow");
    let flag = |id: &str| {
        m.try_get_one::<bool>(id)
            .ok()
            .flatten()
            .copied()
            .unwrap_or(false)
    };
    let interactive = file.is_none() || flag("interactive");
    if let Some(f) = &file
        && sc_app::script::language_of(Path::new(f)).is_some()
    {
        return run_script(reg, build, workers, m, host, notes, f, io);
    }
    if let Some(d) = folder_without_script(m) {
        return io.fail(d);
    }
    if interactive && !host.interactive {
        return io.fail(Diagnostic::new(
            NO_TERMINAL,
            "`siliconcraft run` without a flow and `siliconcraft run -i` need a terminal on standard input and \
             output; `siliconcraft run FLOW` runs a flow without one",
        ));
    }
    let workers = match workers {
        Ok(w) => w,
        Err(d) => return io.fail(d),
    };
    sc_app::phases::set_enabled(!flag("no_phases"));
    let set = match sets(m) {
        Ok(s) => s,
        Err(d) => return io.fail(d),
    };
    let has_run_dir = text(m, "run_dir").is_some() || host.runs.is_some();
    let trace = match trace_filter(m, has_run_dir) {
        Ok(t) => t,
        Err(d) => return io.fail(d),
    };
    let flow = match &file {
        Some(f) => {
            let text = match std::fs::read_to_string(f) {
                Ok(t) => t,
                Err(e) => {
                    return io.fail(Diagnostic::new(
                        craft_format::IO0002,
                        format!("cannot read flow file `{f}`: {e}"),
                    ));
                }
            };
            match Flow::parse(&text, f, &reg) {
                Ok(f) => f,
                Err(d) => return io.fail(d),
            }
        }
        None => Flow {
            knobs: toml::Table::new(),
            steps: Vec::new(),
        },
    };
    if !interactive && flow.steps.is_empty() {
        return io.fail(Diagnostic::new(
            FLOW_EMPTY,
            format!(
                "the flow file `{}` has no step, so `siliconcraft run` has nothing to run; `siliconcraft run` \
                 without a flow starts an interactive session",
                file.as_deref().unwrap_or_default()
            ),
        ));
    }
    let (run_dir, claimed) = match (text(m, "run_dir"), &host.runs) {
        (Some(d), _) => (Some(PathBuf::from(d)), false),
        (None, Some(base)) => match claim_next(base) {
            Ok(d) => (Some(d), true),
            Err(d) => return io.fail(d),
        },
        (None, None) => (None, false),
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
        run_dir: run_dir.clone(),
        input_run: text(m, "input_run").map(PathBuf::from),
        sarif: text(m, "sarif").map(PathBuf::from),
        notes,
    };
    let print = flag("print_output");
    let code = start(reg, Front::Flow(inv), interactive, print, trace, host, io);
    if claimed && let Some(d) = &run_dir {
        remove_if_empty(d);
    }
    code
}

#[cfg(not(feature = "tui"))]
#[allow(
    clippy::too_many_arguments,
    clippy::needless_pass_by_value,
    reason = "the same arguments as the terminal UI build"
)]
fn start(
    reg: Registry,
    front: Front,
    _interactive: bool,
    print: bool,
    trace: Option<String>,
    host: &Host,
    io: &mut Io,
) -> i32 {
    match front {
        Front::Flow(inv) => run_plain(reg, inv, trace.as_deref(), PrintOutput::Flag(print), io),
        Front::Script(inv) => run_script_plain(reg, inv, trace.as_deref(), print, host, io),
    }
}

/// A script with plain output (the build without the terminal UI): the run directory, the
/// trace and `phases.json`, and the first SIGINT or SIGTERM cancels the running command.
#[cfg(not(feature = "tui"))]
#[allow(
    clippy::needless_pass_by_value,
    reason = "the registry is shared by value, as for a flow"
)]
fn run_script_plain(
    reg: Registry,
    inv: sc_app::script::ScriptInvocation,
    trace: Option<&str>,
    print: bool,
    host: &Host,
    io: &mut Io,
) -> i32 {
    let run_dir = inv.run_dir.clone();
    let installed = match (trace, &run_dir) {
        (Some(filter), Some(root)) => {
            sc_app::trace::init_subscriber(Some(filter), Some(&root.join("trace.log")), false)
        }
        (None, Some(_)) => sc_app::trace::init_subscriber(None, None, false),
        _ => Ok(()),
    };
    if let Err(d) = installed {
        return io.fail(d);
    }
    if run_dir.is_some() {
        sc_app::phases::begin_run(run_dir.as_deref());
    }
    let reg = Arc::new(reg);
    let (err, color, view_reg) = (io.err.clone(), io.color, Arc::clone(&reg));
    let plain = move || {
        vec![Box::new(PlainOut::new(err, color, View::new(&view_reg)))
            as Box<dyn sc_app::sink::Sink>]
    };
    let cancel = CancelHandle::default();
    let signalled = if host.process {
        match cancel_on_signals(&cancel) {
            Ok(s) => Some(s),
            Err(d) => return io.fail(d),
        }
    } else {
        None
    };
    let done = craft_tcl::execute(
        reg,
        inv,
        plain,
        Vec::new(),
        cancel,
        craft_tcl::TclLimits::default(),
    );
    if let Err(w) = sc_app::phases::write_run(run_dir.as_deref()) {
        io.print(w);
    }
    let code = match done {
        Ok((report, _)) => {
            if print
                && let Some(text) = last_output_text(&report)
                && let Err(code) = io.write_out(text.as_bytes())
            {
                return code;
            }
            i32::from(report.error.is_some())
        }
        Err(d) => io.fail(d),
    };
    // A script ended by a signal exits with `128 + signal`, as a flow does.
    match signalled.map(|s| s.load(std::sync::atomic::Ordering::SeqCst)) {
        Some(sig) if sig > 0 => 128 + sig,
        _ => code,
    }
}

#[cfg(feature = "tui")]
#[allow(
    clippy::too_many_arguments,
    reason = "the parts of one request, taken apart by the caller"
)]
fn start(
    reg: Registry,
    front: Front,
    interactive: bool,
    print: bool,
    trace: Option<String>,
    host: &Host,
    io: &mut Io,
) -> i32 {
    use crate::tui::app::{
        Ext, Headless, NoSignals, Request, Surface as _, TermSurface, install_panic_exit, run_app,
    };
    use crate::tui::catalog::Catalog;
    use crate::tui::{Guard, stdout_sink};

    // The guard of the terminal with SIGINT caught, and the exit of a panic of the loop.
    let guard = |sink: crate::tui::Sink, cancel: &CancelHandle| -> Result<Guard, Diagnostic> {
        let err = |e: std::io::Error| {
            Diagnostic::new(
                craft_format::IO0002,
                format!("cannot install the signal handlers: {e}"),
            )
        };
        let mut g = Guard::install(sink).map_err(err)?;
        g.catch_interrupt().map_err(err)?;
        install_panic_exit(cancel.clone());
        Ok(g)
    };

    let drawn = output_mode(host, crate::tui::scroll_regions_work) == Output::Drawn;
    if drawn {
        crate::tui::set_look(crate::tui::braille_works());
    }
    if interactive && !drawn {
        return io.fail(Diagnostic::new(
            sc_app::codes::NO_SCROLL_REGIONS,
            "the terminal does not support scroll regions, so an interactive `siliconcraft run` cannot \
             draw; `siliconcraft run FLOW` prints plain lines on it",
        ));
    }
    let build = front.build();
    let reg = Arc::new(reg);
    let cat = Arc::new(Catalog::new(&reg, &build));
    let req = Request {
        reg,
        cat,
        front,
        interactive,
        print_output: print,
        color: io.color,
        trace,
        build: build.text.clone(),
        #[cfg(test)]
        test_sink: None,
    };
    let cancel = CancelHandle::default();
    let ext = Ext { input: drawn };
    let (code, out, diags) = if drawn {
        let surface = crossterm::terminal::enable_raw_mode().and_then(|()| {
            let (bg, row) = crate::tui::query_background_and_row();
            let (w, h) = crossterm::terminal::size()?;
            let row = row.unwrap_or(h.saturating_sub(1));
            Ok((
                TermSurface::new(ratatui::layout::Size::new(w, h), row, interactive)?,
                bg,
            ))
        });
        let (mut surface, bg) = match surface {
            Ok(s) => s,
            Err(e) => {
                let _ = crossterm::terminal::disable_raw_mode();
                return io.fail(Diagnostic::new(
                    craft_format::IO0002,
                    format!("cannot set up the terminal: {e}"),
                ));
            }
        };
        let guard = match guard(stdout_sink(), &cancel) {
            Ok(g) => g,
            Err(d) => {
                surface.restore();
                return io.fail(d);
            }
        };
        surface.keep_screen_when(guard.keep_screen());
        let result = run_app(req, &mut surface, None, ext, &cancel, bg, &guard);
        guard.restore_mode();
        result
    } else if host.process {
        // No terminal to restore, but SIGINT cancels and SIGTERM ends the run the same way.
        let guard = match guard(Arc::new(std::sync::Mutex::new(std::io::sink())), &cancel) {
            Ok(g) => g,
            Err(d) => return io.fail(d),
        };
        let plain = Some(Box::new(io.err.clone()) as Box<dyn std::io::Write + Send>);
        run_app(req, &mut Headless, plain, ext, &cancel, None, &guard)
    } else {
        let plain = Some(Box::new(io.err.clone()) as Box<dyn std::io::Write + Send>);
        run_app(req, &mut Headless, plain, ext, &cancel, None, &NoSignals)
    };
    for d in diags {
        io.print(d);
    }
    for t in out {
        if let Err(c) = io.write_out(t.as_bytes()) {
            return c;
        }
    }
    let _ = std::io::Write::flush(&mut io.err);
    code
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(interactive: bool) -> Host {
        Host {
            color_auto: false,
            help_color_auto: false,
            width: 80,
            interactive,
            runs: None,
            process: false,
        }
    }

    #[test]
    fn output_is_drawn_only_on_a_terminal_that_passes_the_probe() {
        assert_eq!(output_mode(&host(true), || true), Output::Drawn);
        assert_eq!(output_mode(&host(true), || false), Output::Plain);
        let mut probed = false;
        let mode = output_mode(&host(false), || {
            probed = true;
            true
        });
        assert_eq!(mode, Output::Plain);
        assert!(!probed, "the probe runs only on a terminal");
    }

    /// The scroll region probe is read in one place of `run.rs`, behind `output_mode`, which
    /// both flow languages reach through `start`; the script front end picks no sink of its own.
    #[test]
    fn one_function_chooses_the_output_for_every_front_end() {
        let src = include_str!("run.rs");
        let code = &src[..src.find("#[cfg(test)]\nmod tests").unwrap()];
        assert_eq!(code.matches("scroll_regions_work").count(), 1);
        let start = code.find("fn run_tcl(").unwrap();
        let end = code.find("pub(crate) enum Front").unwrap();
        let tcl = &code[start..end];
        assert!(
            !tcl.contains("PlainOut"),
            "run_tcl picks no output of its own"
        );
        assert!(
            !tcl.contains("craft_tcl::execute"),
            "run_tcl does not run the script itself"
        );
        assert_eq!(tcl.matches("start(").count(), 1);
    }
}
