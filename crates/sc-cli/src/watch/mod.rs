//! `sc watch <run>`: a terminal dashboard that follows `events.jsonl` of a run directory.
//!
//! It is display only. It opens the file read-only, reads it on a timer in the same thread
//! that draws, and never writes into the run directory, so it cannot block the engine.
//! There is no live-attach protocol yet; see the design page `terminal-dashboard.md`.

mod model;
mod tail;
mod ui;

use std::io::IsTerminal;
use std::path::Path;
use std::time::Duration;

use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use sc_api::diag::Diagnostic;
use sc_app::codes::WATCH_NO_TERMINAL;

use model::State;
use tail::{MAX_PER_POLL, Poll, Tail};

/// How long the loop waits for a key before it reads the file again.
const TICK: Duration = Duration::from_millis(200);

fn io_error(what: &str, e: &std::io::Error) -> Diagnostic {
    Diagnostic::new(sc_io::IO0002, format!("{what}: {e}"))
}

/// Shows the dashboard for `run` until the user quits.
///
/// # Errors
///
/// `APP0405` if standard input or output is not a terminal, `IO0002` if `run` is not a
/// directory or the terminal fails.
pub fn watch(run: &Path) -> Result<(), Diagnostic> {
    if !(std::io::stdin().is_terminal() && std::io::stdout().is_terminal()) {
        return Err(Diagnostic::new(
            WATCH_NO_TERMINAL,
            "`sc watch` needs a terminal on standard input and output",
        ));
    }
    if !run.is_dir() {
        return Err(Diagnostic::new(
            sc_io::IO0002,
            format!("`{}` is not a run directory", run.display()),
        ));
    }
    // `try_init` also installs a panic hook that restores the terminal.
    let mut terminal =
        ratatui::try_init().map_err(|e| io_error("cannot set up the terminal", &e))?;
    let result = event_loop(&mut terminal, run);
    ratatui::restore();
    result.map_err(|e| io_error("terminal error", &e))
}

fn event_loop(terminal: &mut DefaultTerminal, run: &Path) -> std::io::Result<()> {
    let mut tail = Tail::new(run.join("events.jsonl"));
    let mut state = State::new(&run.display().to_string());
    loop {
        let polled = tail.poll(&mut |line| state.feed(&line));
        state.poll_result(&polled);
        terminal.draw(|frame| ui::draw(frame, &state))?;
        // While a backlog is pending, read on without waiting; keys are still handled.
        let backlog = matches!(polled, Ok(Poll::Read(n)) if n >= MAX_PER_POLL);
        if !event::poll(if backlog { Duration::ZERO } else { TICK })? {
            continue;
        }
        let Event::Key(key) = event::read()? else {
            continue;
        };
        if key.kind != KeyEventKind::Press {
            continue;
        }
        let page = usize::from(terminal.size()?.height / 2).max(1);
        match key.code {
            KeyCode::Char('q') | KeyCode::Esc => return Ok(()),
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                return Ok(());
            }
            KeyCode::Char('f') => state.cycle_filter(),
            KeyCode::Up | KeyCode::Char('k') => state.scroll_up(1),
            KeyCode::Down | KeyCode::Char('j') => state.scroll_down(1),
            KeyCode::PageUp => state.scroll_up(page),
            KeyCode::PageDown => state.scroll_down(page),
            KeyCode::End | KeyCode::Char('G') => state.scroll_back = 0,
            _ => {}
        }
    }
}
