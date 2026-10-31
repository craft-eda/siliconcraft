//! `sc watch <run>`: the terminal view of a run directory, drawn from `events.jsonl` and
//! `live.jsonl`.
//!
//! It draws what `sc run` draws (live area, status line, history in the scrollback) with no
//! composer. It is display only: both files are opened read-only on every poll and nothing
//! is written into the run directory, so the engine never waits for it. `events.jsonl` is
//! the record and is complete without `live.jsonl`; a missing or damaged live file only
//! takes the live area away. Design page: `design/tools-and-ui/terminal-dashboard.mdx`.

mod tail;

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crossterm::event::{self, Event as TermEvent, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::layout::{Rect, Size};
use ratatui::text::Line;
use sc_api::diag::Diagnostic;
use sc_api::event::Event;
use sc_app::Registry;
use sc_app::codes::NO_TERMINAL;
use sc_app::sink::live::LiveLine;
use sc_kernel::job::Progress;

use crate::plain::history_text;
use crate::tui::{
    FrameClock, InlineTerminal, Motion, draw_live, draw_status, history_lines, live_height,
    scroll_regions_work,
};
use crate::view::{HistoryItem, View};
use tail::{Line as TailLine, MAX_PER_POLL, Poll, Tail};

/// How often the files are read when nothing else wakes the loop, in milliseconds.
const POLL_MS: u64 = 200;

fn io_error(what: &str, e: &io::Error) -> Diagnostic {
    Diagnostic::new(sc_io::IO0002, format!("{what}: {e}"))
}

/// The two files of a run and the view they feed.
struct Follower<'a> {
    reg: &'a Registry,
    events_path: PathBuf,
    live_path: PathBuf,
    events: Tail,
    live: Tail,
    view: View,
    /// Lines that were not an event or a live line, or were too long.
    skipped: u64,
}

impl<'a> Follower<'a> {
    fn new(reg: &'a Registry, run: &Path) -> Self {
        let events_path = run.join("events.jsonl");
        let live_path = run.join("live.jsonl");
        Self {
            reg,
            events: Tail::new(events_path.clone()),
            live: Tail::new(live_path.clone()),
            events_path,
            live_path,
            view: View::new(reg),
            skipped: 0,
        }
    }

    /// Starts over: both files are read again from the start.
    fn restart(&mut self) {
        self.events = Tail::new(self.events_path.clone());
        self.live = Tail::new(self.live_path.clone());
        self.view = View::new(self.reg);
    }

    /// Reads what both files gained. `t_ms` is the time of the arrival; the live file is read
    /// first, so the metrics of a step are in before its end. Returns true while a backlog is
    /// waiting. A read error, a missing file or a damaged line leaves the record alone.
    fn poll(&mut self, t_ms: u64) -> bool {
        let mut skipped = 0;
        let view = &mut self.view;
        let live = self.live.poll(&mut |line| match line {
            TailLine::Text(b) => match serde_json::from_slice::<LiveLine>(b) {
                Ok(LiveLine::Event { event, .. }) => view.live(&event, t_ms),
                Ok(LiveLine::Work {
                    step, done, total, ..
                }) => view.work(&step, Progress { done, total }),
                // The record closes the step.
                Ok(LiveLine::StepEnd { .. }) => {}
                Err(_) => skipped += 1,
            },
            TailLine::TooLong => skipped += 1,
        });
        let events = self.events.poll(&mut |line| match line {
            TailLine::Text(b) => match serde_json::from_slice::<Event>(b) {
                Ok(e) => view.record(&e, t_ms),
                Err(_) => skipped += 1,
            },
            TailLine::TooLong => skipped += 1,
        });
        self.skipped += skipped;
        if matches!(events, Ok(Poll::Truncated)) {
            // The record was replaced: what was read of it no longer holds.
            self.restart();
            return true;
        }
        if matches!(live, Ok(Poll::Truncated)) {
            // Live lines only decorate the running step; the record stays as it is.
            self.live = Tail::new(self.live_path.clone());
        }
        let more = |p: &io::Result<Poll>| matches!(p, Ok(Poll::Read(n)) if *n >= MAX_PER_POLL);
        more(&live) || more(&events)
    }
}

/// Shows the run in `run` until the user quits (`q`, `Esc` or Ctrl-C).
///
/// Without scroll regions (the probe fails) it prints the history read so far as plain lines
/// and returns.
///
/// # Errors
///
/// `APP0405` if standard input or output is not a terminal (`interactive` is false), `IO0002` if `run` is not a
/// directory or the terminal fails.
pub fn watch(reg: &Registry, run: &Path, interactive: bool) -> Result<(), Diagnostic> {
    if !interactive {
        return Err(Diagnostic::new(
            NO_TERMINAL,
            "`sc watch` needs a terminal on standard input and output",
        ));
    }
    if !run.is_dir() {
        return Err(Diagnostic::new(
            sc_io::IO0002,
            format!("`{}` is not a run directory", run.display()),
        ));
    }
    let mut follower = Follower::new(reg, run);
    if !scroll_regions_work() {
        return plain(&mut follower).map_err(|e| io_error("cannot print", &e));
    }
    let (cols, rows) =
        crossterm::terminal::size().map_err(|e| io_error("cannot set up the terminal", &e))?;
    crossterm::terminal::enable_raw_mode()
        .map_err(|e| io_error("cannot set up the terminal", &e))?;
    let row = crossterm::cursor::position().map_or(0, |(_, y)| y);
    let mut term = InlineTerminal::new(io::stdout(), Size::new(cols, rows), row);
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        // Best effort: the terminal must be usable before the message is printed.
        let _ = crossterm::terminal::disable_raw_mode();
        let _ = io::stdout().write_all(b"\x1b[r\x1b[0m\x1b[?25h\r\n");
        let _ = io::stdout().flush();
        previous(info);
    }));
    let result = event_loop(&mut term, &mut follower);
    let restored = term.restore();
    // The previous hook moved into ours; the default one is what is left to install.
    let _ = std::panic::take_hook();
    result
        .and(restored)
        .map_err(|e| io_error("terminal error", &e))
}

/// Prints the history of the files as they are now, one plain line per row.
fn plain(f: &mut Follower<'_>) -> io::Result<()> {
    let mut out = io::stdout().lock();
    while f.poll(0) {}
    for item in f.view.take_history() {
        for line in history_text(&item, false) {
            writeln!(out, "{line}")?;
        }
    }
    out.flush()
}

fn lines_of(items: &[HistoryItem], width: u16) -> Vec<Line<'static>> {
    items.iter().flat_map(|i| history_lines(i, width)).collect()
}

fn event_loop(term: &mut InlineTerminal<io::Stdout>, f: &mut Follower<'_>) -> io::Result<()> {
    let motion = Motion::from_env();
    let mut clock = FrameClock::new();
    let mut width = term.viewport().width;
    loop {
        let backlog = f.poll(clock.elapsed_ms());
        let items = f.view.take_history();
        if !items.is_empty() {
            term.insert_history(&lines_of(&items, width))?;
        }
        term.set_viewport_height(live_height(&f.view) + 1);
        let now = clock.elapsed_ms();
        let view = &f.view;
        term.draw(|frame| {
            let area = frame.area();
            let live_h = area.height.saturating_sub(1);
            let live_area = Rect::new(area.x, area.y, area.width, live_h);
            let status = Rect::new(area.x, area.y + live_h, area.width, area.height - live_h);
            draw_live(frame, live_area, view, now, motion);
            draw_status(frame, status, view, now);
        })?;
        clock.set_animating(motion == Motion::Full && f.view.running().is_some());
        clock.drawn();
        clock.request_in(POLL_MS);
        let wait = if backlog {
            Duration::ZERO
        } else {
            clock.wait()
        };
        if event::poll(wait)? {
            // Take every key that is waiting before the next draw.
            loop {
                match event::read()? {
                    TermEvent::Key(k) if k.kind == KeyEventKind::Press => match k.code {
                        KeyCode::Char('q') | KeyCode::Esc => return Ok(()),
                        KeyCode::Char('c') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                            return Ok(());
                        }
                        _ => {}
                    },
                    TermEvent::Resize(w, h) => {
                        width = w;
                        term.resize(Size::new(w, h));
                    }
                    _ => {}
                }
                if !event::poll(Duration::ZERO)? {
                    break;
                }
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, reason = "tests may unwrap")]
mod tests {
    use std::collections::BTreeMap;

    use sc_api::event::{EventBody, StepStatus};
    use sc_api::live::LiveEvent;

    use super::*;
    use crate::view::PhaseState;

    fn jsonl<T: serde::Serialize>(items: &[T]) -> String {
        items
            .iter()
            .map(|i| serde_json::to_string(i).unwrap() + "\n")
            .collect()
    }

    fn begin(step: &str) -> Event {
        Event {
            step: step.into(),
            body: EventBody::StepBegin {
                command: "t.cmd".into(),
            },
        }
    }

    fn end(step: &str) -> Event {
        Event {
            step: step.into(),
            body: EventBody::StepEnd {
                status: StepStatus::Ok,
                backends: BTreeMap::new(),
            },
        }
    }

    fn live_phase(step: &str, begin: bool) -> LiveLine {
        LiveLine::Event {
            t_ms: 5,
            event: LiveEvent::Phase {
                step: step.into(),
                path: vec!["solve".into()],
                begin,
            },
        }
    }

    fn results(f: &mut Follower<'_>) -> Vec<String> {
        f.view
            .take_history()
            .into_iter()
            .filter_map(|i| match i {
                HistoryItem::StepResult { step, .. } => Some(step),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn watch_shows_live_phases_from_live_jsonl() {
        let d = tempfile::tempdir().unwrap();
        let reg = Registry::new();
        std::fs::write(d.path().join("events.jsonl"), jsonl(&[begin("a")])).unwrap();
        std::fs::write(
            d.path().join("live.jsonl"),
            jsonl(&[
                LiveLine::Event {
                    t_ms: 1,
                    event: LiveEvent::StepBegin {
                        step: "a".into(),
                        command: "t.cmd".into(),
                    },
                },
                LiveLine::Work {
                    t_ms: 4,
                    step: "a".into(),
                    done: 3,
                    total: 10,
                },
                live_phase("a", true),
            ]),
        )
        .unwrap();
        let mut f = Follower::new(&reg, d.path());
        f.poll(10);
        let r = f.view.running().expect("step a runs");
        assert_eq!(r.step, "a");
        assert_eq!(r.phases.len(), 1);
        assert_eq!(r.phases[0].path, ["solve"]);
        assert_eq!(r.phases[0].state, PhaseState::Running);
        assert_eq!(r.progress, Some(Progress { done: 3, total: 10 }));
        assert_eq!(f.skipped, 0);
    }

    #[test]
    fn missing_or_truncated_live_jsonl_shows_the_record() {
        let d = tempfile::tempdir().unwrap();
        let reg = Registry::new();
        let events = jsonl(&[begin("a"), end("a"), begin("b"), end("b")]);
        std::fs::write(d.path().join("events.jsonl"), events).unwrap();
        // No live.jsonl at all.
        let mut f = Follower::new(&reg, d.path());
        f.poll(10);
        assert_eq!(results(&mut f), ["a", "b"]);
        assert!(f.view.running().is_none());
        // A live file that is cut in the middle of a line, then replaced by a shorter one.
        let live = jsonl(&[live_phase("c", true), live_phase("c", false)]);
        std::fs::write(d.path().join("live.jsonl"), &live[..live.len() - 20]).unwrap();
        f.poll(20);
        std::fs::write(d.path().join("live.jsonl"), "{").unwrap();
        f.poll(30);
        assert!(f.view.running().is_none());
        assert_eq!(f.view.status().k, 2);
        assert!(results(&mut f).is_empty(), "the record is not read twice");
        assert_eq!(f.skipped, 0, "a half line waits for its end");
    }
}
