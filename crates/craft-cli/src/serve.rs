//! `siliconcraft serve`: the HTTP service of one checkpoint. All logic is in `sc-server`.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use craft_api::diag::Diagnostic;
use craft_cmd_base::BuildId;
use craft_worker::Workers;
use sc_app::codes::SERVE_START;
use serde_json::json;

use crate::{Io, required};

#[allow(
    clippy::too_many_lines,
    reason = "the checks, the options, the start and the stop of one command in order"
)]
pub(super) fn serve(
    reg: sc_app::Registry,
    args: &crate::args::Leaf<'_>,
    build: &BuildId,
    workers: Result<Workers, Diagnostic>,
    io: &mut Io,
) -> i32 {
    let workers = match workers {
        Ok(w) => w,
        Err(d) => return io.fail(d),
    };
    let hermetic = args.get_flag("hermetic");
    // The `--set` values are checked as `siliconcraft run` checks them: an unknown knob or a bad value is an
    // error here, not a value that is ignored.
    let set = match crate::run::sets(args) {
        Ok(s) => s,
        Err(d) => return io.fail(d),
    };
    let mut knobs = craft_api::knob::KnobValues::new();
    match sc_app::resolve::check_set(&reg, &set) {
        Ok(checked) => {
            for (k, v) in checked {
                knobs.insert(k, v);
            }
        }
        Err(d) => return io.fail(d),
    }
    // A known knob that nothing the view runs reads is said, not dropped.
    for name in sc_app::served_timing::unread_knobs(&reg, knobs.iter().map(|(k, _)| k.as_str())) {
        io.print(Diagnostic::new(
            sc_app::codes::SERVE_KNOB_UNREAD,
            format!(
                "knob `{name}` of `--set` is read by no command of the view and not by the timer"
            ),
        ));
    }
    let live = args.get_flag("live").then(|| sc_server::LiveOptions {
        registry: Arc::new(reg),
        options: sc_app::prepare::RunOptions {
            from: None,
            to: None,
            set: set.clone(),
            hermetic,
            python: false,
            build: build.clone(),
            workers: workers.clone(),
        },
        work: PathBuf::from(required(args, "work")),
        history_commands: args
            .get_one::<usize>("history_commands")
            .copied()
            .unwrap_or(sc_app::session::DEFAULT_MAX_ACCEPTED_COMMANDS),
        observations: 4096,
        hooks: Arc::default(),
    });
    let opts = sc_server::Options {
        checkpoint: PathBuf::from(required(args, "checkpoint")),
        run: PathBuf::from(required(args, "run")),
        tool_version: sc_app::store::tool_version(build, &workers),
        hermetic,
        build_threads: args.get_one::<usize>("threads").copied().unwrap_or(0),
        on_demand: args.get_flag("on_demand"),
        config: sc_server::Config {
            knobs,
            ..sc_server::Config::default()
        },
        live,
    };
    // The value in use is said, whether it was given or is the default.
    if let Some(l) = &opts.live {
        match sc_app::session::SessionHistoryPolicy::new(l.history_commands) {
            Ok(p) => io.print(p.startup_note()),
            Err(d) => return io.fail(d),
        }
    }
    let ready = match sc_server::prepare(&opts) {
        Ok(r) => r,
        Err(d) => return io.fail(d),
    };
    for n in &ready.notes {
        io.print(n.clone());
    }
    let ready_line = json!({
        "mode": if opts.live.is_some() { "live" } else { "read_only" },
        "socket": opts.run.join("session.sock").display().to_string(),
        "content_id": ready.state.content_id(),
        "pyramid": ready.pyramid.as_ref().map(|p| p.display().to_string()),
        "reused": ready.reused,
    });
    if let Err(code) = io.write_out(format!("{ready_line}\n").as_bytes()) {
        return code;
    }
    // SIGINT and SIGTERM set a flag; one small thread turns it into a stop.
    let signalled = Arc::new(AtomicBool::new(false));
    for sig in [signal_hook::consts::SIGINT, signal_hook::consts::SIGTERM] {
        if let Err(e) = signal_hook::flag::register(sig, Arc::clone(&signalled)) {
            return io.fail(Diagnostic::new(
                SERVE_START,
                format!("cannot catch signals: {e}"),
            ));
        }
    }
    let stop = Arc::new(sc_server::Stop::default());
    let watcher = {
        let (stop, signalled) = (Arc::clone(&stop), Arc::clone(&signalled));
        std::thread::Builder::new()
            .name("sc-serve-signals".into())
            .spawn(move || {
                while !signalled.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(100));
                }
                stop.stop();
            })
    };
    if let Err(e) = watcher {
        return io.fail(Diagnostic::new(
            SERVE_START,
            format!("cannot start the signal thread: {e}"),
        ));
    }
    if args.get_flag("exit_on_stdin_close")
        && let Err(e) = stop_at_end_of_input(&stop)
    {
        return io.fail(Diagnostic::new(
            SERVE_START,
            format!("cannot start the standard input thread: {e}"),
        ));
    }
    let note: sc_server::NoteFn = Arc::new(io.printer());
    match ready.serve(&stop, &note) {
        Ok(()) => 0,
        Err(d) => io.fail(d),
    }
}

/// A client that started this process keeps its standard input open; when it ends, so does the
/// server (a process on another machine gets no signal when the connection to its client drops).
fn stop_at_end_of_input(stop: &Arc<sc_server::Stop>) -> std::io::Result<()> {
    let stop = Arc::clone(stop);
    std::thread::Builder::new()
        .name("sc-serve-stdin".into())
        .spawn(move || {
            let _ = std::io::copy(&mut std::io::stdin(), &mut std::io::sink());
            stop.stop();
        })
        .map(|_| ())
}
