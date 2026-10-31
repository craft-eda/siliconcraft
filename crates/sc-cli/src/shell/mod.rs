//! `sc shell`: an interactive console on a checkpoint-backed session.
//!
//! Each line is one registry command with typed options, run by the same session and flow
//! runner as `sc flow run`. `save` writes the lines as a flow file. The shell is display
//! only: it writes no run directory and no event log, and nothing it prints is a
//! deterministic output. There is no attach to a running job. See the design page
//! `design/tools-and-ui/interactive-shell.mdx`.
//!
//! The line parser, the completer and the engine know nothing about the terminal; `term.rs`
//! is the only file that uses reedline.

pub(crate) mod catalog;
pub(crate) mod complete;
mod engine;
mod lex;
pub(crate) mod line;
#[cfg(test)]
mod props;
mod signals;
mod term;

use std::ffi::OsStr;
use std::path::PathBuf;

use sc_api::diag::Diagnostic;
use sc_app::codes::NO_TERMINAL;
use sc_app::{BuildId, Registry};
use sc_worker::Workers;

use crate::Io;
use engine::Engine;

/// Where the line history is kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum History {
    /// `$XDG_STATE_HOME/siliconcraft/shell-history`, or `~/.local/state/...`; none if
    /// neither variable is set.
    Default,
    File(PathBuf),
    Off,
}

/// The history file for a choice, given the environment. A relative `XDG_STATE_HOME` is
/// ignored, as the XDG specification says.
pub(crate) fn history_path(
    choice: &History,
    xdg_state: Option<&OsStr>,
    home: Option<&OsStr>,
) -> Option<PathBuf> {
    match choice {
        History::Off => None,
        History::File(p) => Some(p.clone()),
        History::Default => {
            let base = xdg_state
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .or_else(|| {
                    home.filter(|h| !h.is_empty())
                        .map(|h| PathBuf::from(h).join(".local/state"))
                })?;
            Some(base.join("siliconcraft").join("shell-history"))
        }
    }
}

/// Runs the shell until the user quits.
///
/// # Errors
/// `APP0405` if standard input or output is not a terminal (`interactive` is false), `IO0002` if the terminal or the
/// session store fails.
pub(crate) fn shell(
    reg: Registry,
    build: BuildId,
    workers: Workers,
    io: &mut Io,
    history: &History,
    interactive: bool,
) -> Result<(), Diagnostic> {
    if !interactive {
        return Err(Diagnostic::new(
            NO_TERMINAL,
            "`sc shell` needs a terminal on standard input and output",
        ));
    }
    let engine = Engine::new(reg, build, workers)?;
    signals::install(signals::Hooks {
        root: engine.root(),
        cancel: engine.cancel_handle(),
        running: engine.running_flag(),
        exit: Box::new(|code| {
            // The editor leaves the terminal in raw mode while it waits for a key.
            let _ = crossterm::terminal::disable_raw_mode();
            std::process::exit(code)
        }),
    })
    .map_err(|e| {
        Diagnostic::new(
            sc_io::IO0002,
            format!("cannot install the signal handlers: {e}"),
        )
    })?;
    let path = history_path(
        history,
        std::env::var_os("XDG_STATE_HOME").as_deref(),
        std::env::var_os("HOME").as_deref(),
    );
    term::run(engine, io, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_follows_xdg_then_home_and_can_be_off() {
        let d = History::Default;
        assert_eq!(
            history_path(&d, Some("/x/state".as_ref()), Some("/h".as_ref())),
            Some(PathBuf::from("/x/state/siliconcraft/shell-history"))
        );
        assert_eq!(
            history_path(&d, None, Some("/h".as_ref())),
            Some(PathBuf::from("/h/.local/state/siliconcraft/shell-history"))
        );
        // A relative XDG path is ignored.
        assert_eq!(
            history_path(&d, Some("rel".as_ref()), Some("/h".as_ref())),
            Some(PathBuf::from("/h/.local/state/siliconcraft/shell-history"))
        );
        // No place to keep it: none.
        assert_eq!(history_path(&d, None, None), None);
        assert_eq!(history_path(&d, None, Some("".as_ref())), None);
        assert_eq!(history_path(&History::Off, Some("/x".as_ref()), None), None);
        assert_eq!(
            history_path(&History::File("/f".into()), None, None),
            Some(PathBuf::from("/f"))
        );
    }
}
