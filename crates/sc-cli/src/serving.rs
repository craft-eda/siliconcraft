//! Builtin service arguments and process control; publication stays in sc-app.
use super::{Io, required, text};
use clap::{ArgMatches, parser::ValueSource};
use sc_api::diag::Diagnostic;
use sc_app::{
    codes::{VIEW_DEFAULTS, VIEW_OPTION},
    view::serving::{ServeConfig, rpc_proxy, serve_commands, service_diagnostic},
};
use sc_view::{
    error::{ErrorKind, ViewError},
    limits::LimitConfig,
};
use std::{io::Read, os::fd::AsFd, path::Path};

pub(super) fn run(
    command: &str,
    args: &ArgMatches,
    registry: std::sync::Arc<sc_app::Registry>,
    build: sc_app::BuildId,
    workers: Result<sc_worker::Workers, Diagnostic>,
    io: &mut Io,
) -> i32 {
    for option in ["hermetic", "set", "run_dir", "sarif"] {
        if args.value_source(option) == Some(ValueSource::CommandLine) {
            return io.fail(Diagnostic::new(
                VIEW_OPTION,
                format!(
                    "`--{}` does not apply to `sc {command}`",
                    option.replace('_', "-")
                ),
            ));
        }
    }
    if command == "rpc-proxy" {
        io.print(Diagnostic::new(VIEW_DEFAULTS, "bootstrap_timeout_ms=5000, bootstrap_json_bytes=1048576, bootstrap_frame_bytes=8388608, relay_buffer_bytes=8192"));
        // Stdin's userspace buffer can prefetch bytes beyond a polled frame.
        // A duplicated descriptor gives the relay an unbuffered File instead.
        let input = match std::io::stdin().as_fd().try_clone_to_owned() {
            Ok(input) => std::fs::File::from(input),
            Err(error) => {
                return io.fail(service_diagnostic(&ViewError::new(
                    ErrorKind::Unavailable,
                    format!("cannot open protocol input: {error}"),
                )));
            }
        };
        return match rpc_proxy(Path::new(&required(args, "run")), input, &mut io.out) {
            Ok(()) => 0,
            Err(error) => io.fail(service_diagnostic(&error)),
        };
    }
    let workers = match workers {
        Ok(workers) => workers,
        Err(error) => return io.fail(error),
    };
    let limits = match text(args, "limits") {
        None => LimitConfig::default(),
        Some(path) => match load_limits(Path::new(&path)) {
            Ok(limits) => limits,
            Err(diagnostic) => return io.fail(diagnostic),
        },
    };
    let (mut config, note) = match ServeConfig::resolve(
        limits,
        args.get_one::<u64>("poll_ms").copied(),
        args.get_one::<usize>("cancel_requests").copied(),
    ) {
        Ok(resolved) => resolved,
        Err(error) => return io.fail(service_diagnostic(&error)),
    };
    if let Some(path) = text(args, "timing_config") {
        config.timing = match load_timing(Path::new(&path)) {
            Ok(config) => Some(config),
            Err(diagnostic) => return io.fail(diagnostic),
        };
    }
    io.print(Diagnostic::new(VIEW_DEFAULTS, note));
    let mut signals = match signal_hook::iterator::Signals::new([
        signal_hook::consts::SIGINT,
        signal_hook::consts::SIGTERM,
        signal_hook::consts::SIGHUP,
    ]) {
        Ok(signals) => signals,
        Err(error) => {
            return io.fail(service_diagnostic(&ViewError::new(
                ErrorKind::Unavailable,
                format!("cannot install service signal handlers: {error}"),
            )));
        }
    };
    let command_run = text(args, "command_run");
    let (server, notes) = match serve_commands(
        Path::new(&required(args, "checkpoint")),
        Path::new(&required(args, "run")),
        config,
        registry,
        sc_app::prepare::RunOptions {
            from: None,
            to: None,
            set: Vec::new(),
            hermetic: false,
            python: false,
            build,
            workers,
        },
        command_run.as_deref().map(Path::new),
        args.get_one::<usize>("history_commands").copied(),
    ) {
        Ok(server) => server,
        Err(error) => return io.fail(error.diagnostic()),
    };
    for note in notes {
        io.print(note);
    }
    let signal = signals.forever().next();
    match server.join() {
        Ok(()) => signal.map_or(0, |signal| 128 + signal),
        Err(error) => io.fail(service_diagnostic(&error)),
    }
}

fn load_limits(path: &Path) -> Result<LimitConfig, Diagnostic> {
    let file = std::fs::File::open(path).map_err(|error| {
        Diagnostic::new(
            sc_io::IO0002,
            format!("cannot read limits `{}`: {error}", path.display()),
        )
    })?;
    let mut bytes = Vec::new();
    file.take(65_537).read_to_end(&mut bytes).map_err(|error| {
        Diagnostic::new(
            sc_io::IO0002,
            format!("cannot read limits `{}`: {error}", path.display()),
        )
    })?;
    if bytes.len() > 65_536 {
        return Err(service_diagnostic(&ViewError::new(
            ErrorKind::ResourceExhausted,
            "limits file exceeds 65536 bytes",
        )));
    }
    serde_json::from_slice(&bytes).map_err(|error| {
        service_diagnostic(&ViewError::new(
            ErrorKind::InvalidParams,
            format!("invalid limits file: {error}"),
        ))
    })
}

fn load_timing(
    path: &Path,
) -> Result<sc_app::view::timing_config::ResolvedTimingConfig, Diagnostic> {
    let file = std::fs::File::open(path).map_err(|error| {
        Diagnostic::new(
            sc_io::IO0002,
            format!(
                "cannot read timing configuration `{}`: {error}",
                path.display()
            ),
        )
    })?;
    let mut bytes = Vec::new();
    file.take(65_537).read_to_end(&mut bytes).map_err(|error| {
        Diagnostic::new(
            sc_io::IO0002,
            format!(
                "cannot read timing configuration `{}`: {error}",
                path.display()
            ),
        )
    })?;
    sc_app::view::timing_config::ResolvedTimingConfig::parse(&bytes)
}
