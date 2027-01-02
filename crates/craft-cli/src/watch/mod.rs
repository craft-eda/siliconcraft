//! `siliconcraft watch <run>`: the terminal view of a run directory, drawn from `events.jsonl` and
//! `stream.jsonl`.
//!
//! It draws what `siliconcraft run` draws (live area, status line, history in the scrollback) with no
//! composer. It is display only: both files are opened read-only on every poll and nothing
//! is written into the run directory, so the engine never waits for it. `events.jsonl` is
//! the record and is complete without `stream.jsonl`; a missing or damaged live file only
//! takes the live area and the step times away. Design page:
//! `design/tools-and-ui/terminal-ui.mdx`.

mod tail;

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use craft_api::diag::Diagnostic;
use craft_api::event::{Event, EventBody};
use crossterm::event::{self, Event as TermEvent, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::layout::{Rect, Size};
use ratatui::text::Line;
use sc_app::Registry;
use sc_app::codes::NO_TERMINAL;
use sc_app::stream::StreamEvent;
use sc_app::stream::file::StreamLine;

use crate::plain::item_text;
use crate::snippet::Snippets;
use crate::tui::{
    FrameClock, Guard, InlineTerminal, Motion, braille_works, draw_live, draw_status,
    history_lines_with, live_height, scroll_regions_work, set_look, stdout_sink,
};
#[cfg(unix)]
use crate::tui::{Input, wait_input};
use crate::view::{HistoryItem, MAX_ENDED, MAX_TEXT, View};
use tail::{Line as TailLine, MAX_PER_POLL, Poll, Tail};

/// How often the files are read when nothing else wakes the loop, in milliseconds.
const POLL_MS: u64 = 200;

fn io_error(what: &str, e: &io::Error) -> Diagnostic {
    Diagnostic::new(craft_format::IO0002, format!("{what}: {e}"))
}

fn key(step: &str) -> String {
    step.chars().take(MAX_TEXT).collect()
}

/// The two files of a run and the view they feed.
///
/// The times of steps come from `stream.jsonl` (`t_ms`, milliseconds since that file was
/// created). The view runs on that scale: `offset` places the watcher clock on it, from the
/// newest line of the first poll that saw the file. A record without live lines has no step
/// times, so no step gets an elapsed time.
struct Follower<'a> {
    reg: &'a Registry,
    events_path: PathBuf,
    live_path: PathBuf,
    events: Tail,
    live: Tail,
    view: View,
    /// Lines of `events.jsonl` that were not an event, or were too long.
    skipped: u64,
    /// Live scale minus watcher clock, set by the first poll that saw live lines.
    offset: Option<i64>,
    /// Steps whose begin came from the live file.
    live_begun: BTreeSet<String>,
    /// End times of steps from the live file, until the record ends them.
    live_ended: BTreeMap<String, u64>,
}

impl<'a> Follower<'a> {
    fn new(reg: &'a Registry, run: &Path) -> Self {
        let events_path = run.join("events.jsonl");
        let live_path = run.join("stream.jsonl");
        Self {
            reg,
            events: Tail::new(events_path.clone()),
            live: Tail::new(live_path.clone()),
            events_path,
            live_path,
            view: View::new(reg),
            skipped: 0,
            offset: None,
            live_begun: BTreeSet::new(),
            live_ended: BTreeMap::new(),
        }
    }

    /// Starts over: both files are read again from the start.
    fn restart(&mut self) {
        self.events = Tail::new(self.events_path.clone());
        self.forget_live();
        self.view = View::new(self.reg);
        self.skipped = 0;
    }

    /// Reads the live file again from the start. The view keeps what it has.
    fn forget_live(&mut self) {
        self.live = Tail::new(self.live_path.clone());
        self.offset = None;
        self.live_begun.clear();
        self.live_ended.clear();
    }

    /// The watcher clock on the scale of the view.
    fn view_time(&self, clock_ms: u64) -> u64 {
        let clock = i64::try_from(clock_ms).unwrap_or(i64::MAX);
        u64::try_from(clock.saturating_add(self.offset.unwrap_or(0))).unwrap_or(0)
    }

    fn live_line(&mut self, line: StreamLine) {
        // Both memories are bounded: at the cap they are dropped, and the steps then show
        // no elapsed time.
        let StreamLine { t_ms, event } = line;
        match &event {
            StreamEvent::StepBegin { step, .. } => {
                if self.live_begun.len() >= MAX_ENDED {
                    self.live_begun.clear();
                }
                self.live_begun.insert(key(step));
            }
            StreamEvent::StepEnd { step } => {
                if self.live_ended.len() >= MAX_ENDED {
                    self.live_ended.clear();
                }
                self.live_ended.insert(key(step), t_ms);
            }
            _ => {}
        }
        // The view draws spans and metrics; work samples, rows and stops stay in the file for
        // other readers.
        self.view.live(&event, t_ms);
    }

    fn record_line(&mut self, e: &Event, clock_ms: u64) {
        let now = self.view_time(clock_ms);
        let step = key(&e.step);
        match &e.body {
            EventBody::StepBegin { .. } if !self.live_begun.contains(&step) => {
                self.view.record_untimed(e, now);
            }
            EventBody::StepEnd { .. } => match self.live_ended.remove(&step) {
                Some(t) if self.live_begun.contains(&step) => self.view.record(e, t),
                None if self.live_begun.contains(&step) => self.view.record(e, now),
                _ => self.view.record_untimed(e, now),
            },
            _ => self.view.record(e, now),
        }
    }

    /// Reads what both files gained. `clock_ms` is the watcher clock; the live file is read
    /// first, so the metrics of a step are in before its end. Returns true while a backlog
    /// is waiting. A read error, a missing file or a damaged live line leaves the record
    /// alone.
    fn poll(&mut self, clock_ms: u64) -> bool {
        let mut lines = Vec::new();
        let live = self.live.poll(&mut |line| {
            if let TailLine::Text(b) = line
                && let Ok(l) = serde_json::from_slice::<StreamLine>(b)
            {
                lines.push(l);
            }
        });
        if matches!(live, Ok(Poll::Truncated)) {
            // The lines of the old file only decorated the running step.
            self.forget_live();
        }
        if self.offset.is_none()
            && let Some(t) = lines.iter().map(live_time).max()
        {
            let t = i64::try_from(t).unwrap_or(i64::MAX);
            let c = i64::try_from(clock_ms).unwrap_or(i64::MAX);
            self.offset = Some(t.saturating_sub(c));
        }
        let mut records = Vec::new();
        let mut skipped = 0;
        let events = self.events.poll(&mut |line| match line {
            TailLine::Text(b) => match serde_json::from_slice::<Event>(b) {
                Ok(e) => records.push(e),
                Err(_) => skipped += 1,
            },
            TailLine::TooLong => skipped += 1,
        });
        if matches!(events, Ok(Poll::Truncated)) {
            // The record was replaced: what was read of it no longer holds.
            self.restart();
            return true;
        }
        // The two files are merged in the order of the run: a record line waits until the
        // live file ends the same step, so a poll that reads many steps at once gives each
        // its own times.
        let mut ends = BTreeMap::new();
        for (i, e) in records.iter().enumerate() {
            if matches!(e.body, EventBody::StepEnd { .. }) {
                ends.entry(key(&e.step)).or_insert(i);
            }
        }
        let mut next = 0;
        for l in lines {
            let ended = match &l {
                StreamLine {
                    event: StreamEvent::StepEnd { step },
                    ..
                } => Some(key(step)),
                _ => None,
            };
            self.live_line(l);
            if let Some(&i) = ended.and_then(|s| ends.get(&s)).filter(|i| **i >= next) {
                for e in &records[next..=i] {
                    self.record_line(e, clock_ms);
                }
                next = i + 1;
            }
        }
        for e in &records[next..] {
            self.record_line(e, clock_ms);
        }
        self.skipped += skipped;
        self.view.set_skipped(self.skipped);
        let more = |p: &io::Result<Poll>| matches!(p, Ok(Poll::Read(n)) if *n >= MAX_PER_POLL);
        more(&live) || more(&events)
    }
}

fn live_time(l: &StreamLine) -> u64 {
    l.t_ms
}

/// Shows the run in `run` until the user quits (`q`, `Esc` or Ctrl-C) or SIGTERM or SIGHUP
/// arrives. Returns the exit code: 0, or `128 + signal`. A terminal that is gone counts as
/// SIGHUP, which does not reach a process that left the session of the terminal.
///
/// Without scroll regions (the probe fails) it prints the history read so far as plain lines
/// and returns 0.
///
/// # Errors
///
/// `APP0405` if standard input or output is not a terminal (`interactive` is false), `IO0002` if `run` is not a
/// directory or the terminal fails.
pub fn watch(reg: &Registry, run: &Path, interactive: bool) -> Result<i32, Diagnostic> {
    if !interactive {
        return Err(Diagnostic::new(
            NO_TERMINAL,
            "`siliconcraft watch` needs a terminal on standard input and output",
        ));
    }
    if !run.is_dir() {
        return Err(Diagnostic::new(
            craft_format::IO0002,
            format!("`{}` is not a run directory", run.display()),
        ));
    }
    let mut follower = Follower::new(reg, run);
    if !scroll_regions_work() {
        return plain(&mut follower)
            .map(|()| 0)
            .map_err(|e| io_error("cannot print", &e));
    }
    set_look(braille_works());
    let (cols, rows) =
        crossterm::terminal::size().map_err(|e| io_error("cannot set up the terminal", &e))?;
    crossterm::terminal::enable_raw_mode()
        .map_err(|e| io_error("cannot set up the terminal", &e))?;
    let guard = Guard::install(stdout_sink()).and_then(|mut g| {
        g.leave_on_second_signal()?;
        Ok(g)
    });
    let guard = match guard {
        Ok(g) => g,
        Err(e) => {
            let _ = crossterm::terminal::disable_raw_mode();
            return Err(io_error("cannot set up the terminal", &e));
        }
    };
    let row = crossterm::cursor::position().map_or(0, |(_, y)| y);
    let mut term = InlineTerminal::new(io::stdout(), Size::new(cols, rows), row);
    term.keep_screen_when(guard.keep_screen());
    let result = event_loop(&mut term, &mut follower, &guard);
    let restored = term.restore();
    guard.restore_mode();
    match result {
        // The screen that cannot be restored is the reason to leave.
        Ok(HANGUP) => Ok(HANGUP),
        Ok(code) => restored
            .map(|()| code)
            .map_err(|e| io_error("terminal error", &e)),
        Err(e) => Err(io_error("terminal error", &e)),
    }
}

/// Prints the history of the files as they are now, one plain line per row.
fn plain(f: &mut Follower<'_>) -> io::Result<()> {
    use std::io::Write;
    let mut out = io::stdout().lock();
    while f.poll(0) {}
    let mut snippets = Snippets::new();
    for item in f.view.take_history() {
        out.write_all(item_text(&item, false, &mut snippets).as_bytes())?;
    }
    out.flush()
}

fn lines_of(items: &[HistoryItem], width: u16, snippets: &mut Snippets) -> Vec<Line<'static>> {
    items
        .iter()
        .flat_map(|i| history_lines_with(i, width, snippets))
        .collect()
}

/// The exit code of a terminal that is gone: `128 + SIGHUP`.
const HANGUP: i32 = 128 + 1;

/// Waits at most `wait` for a key. True if the terminal on standard input is gone.
#[cfg(unix)]
fn terminal_gone(wait: Duration) -> io::Result<bool> {
    Ok(wait_input(io::stdin(), wait)? == Input::Gone)
}

/// Without unix the wait is that of crossterm.
#[cfg(not(unix))]
fn terminal_gone(wait: Duration) -> io::Result<bool> {
    event::poll(wait).map(|_| false)
}

fn event_loop(
    term: &mut InlineTerminal<io::Stdout>,
    f: &mut Follower<'_>,
    guard: &Guard,
) -> io::Result<i32> {
    let motion = Motion::from_env();
    let mut clock = FrameClock::new();
    let mut width = term.viewport().width;
    let mut snippets = Snippets::new();
    loop {
        if let Some(code) = guard.pending_exit() {
            return Ok(code);
        }
        let backlog = f.poll(clock.elapsed_ms());
        let items = f.view.take_history();
        if !items.is_empty() {
            term.insert_history(&lines_of(&items, width, &mut snippets))?;
        }
        term.set_viewport_height(live_height(&f.view, width, term.screen_rows()) + 1);
        let now = f.view_time(clock.elapsed_ms());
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
        if terminal_gone(wait)? {
            return Ok(HANGUP);
        }
        if event::poll(Duration::ZERO)? {
            // Take every key that is waiting before the next draw.
            loop {
                match event::read()? {
                    TermEvent::Key(k) if k.kind == KeyEventKind::Press => match k.code {
                        KeyCode::Char('q') | KeyCode::Esc => return Ok(0),
                        KeyCode::Char('c') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                            return Ok(0);
                        }
                        _ => {}
                    },
                    TermEvent::Resize(w, h) => {
                        width = w;
                        term.resize(Size::new(w, h));
                    }
                    _ => {}
                }
                if terminal_gone(Duration::ZERO)? {
                    return Ok(HANGUP);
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

    use craft_api::event::StepStatus;
    use sc_app::stream::SpanKind;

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
                pipeline: None,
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

    fn live_begin(step: &str, t_ms: u64) -> StreamLine {
        StreamLine {
            t_ms,
            event: StreamEvent::StepBegin {
                step: step.into(),
                command: "t.cmd".into(),
            },
        }
    }

    fn live_end(step: &str, t_ms: u64) -> StreamLine {
        StreamLine {
            t_ms,
            event: StreamEvent::StepEnd { step: step.into() },
        }
    }

    /// The open or close of the phase `solve` (id 1).
    fn live_phase(step: &str, begin: bool) -> StreamLine {
        StreamLine {
            t_ms: 5,
            event: if begin {
                StreamEvent::Open {
                    step: step.into(),
                    id: 1,
                    parent: None,
                    span: SpanKind::Phase {
                        name: "solve".into(),
                        unit: String::new(),
                        total: 0,
                    },
                }
            } else {
                StreamEvent::Close {
                    step: step.into(),
                    id: 1,
                }
            },
        }
    }

    fn write(d: &Path, name: &str, text: &str) {
        std::fs::write(d.join(name), text).unwrap();
    }

    /// The finished steps taken from the history, with their elapsed times.
    fn results(f: &mut Follower<'_>) -> Vec<(String, Option<u64>)> {
        f.view
            .take_history()
            .into_iter()
            .filter_map(|i| match i {
                HistoryItem::StepResult {
                    step, elapsed_ms, ..
                } => Some((step, elapsed_ms)),
                _ => None,
            })
            .collect()
    }

    fn names(r: &[(String, Option<u64>)]) -> Vec<&str> {
        r.iter().map(|(s, _)| s.as_str()).collect()
    }

    #[test]
    fn watch_shows_live_phases_from_stream_jsonl() {
        let d = tempfile::tempdir().unwrap();
        let reg = Registry::new();
        write(d.path(), "events.jsonl", &jsonl(&[begin("a")]));
        write(
            d.path(),
            "stream.jsonl",
            &jsonl(&[
                live_begin("a", 1),
                StreamLine {
                    t_ms: 4,
                    event: StreamEvent::Work {
                        step: "a".into(),
                        done: 3,
                        total: 10,
                    },
                },
                live_phase("a", true),
            ]),
        );
        let mut f = Follower::new(&reg, d.path());
        f.poll(10);
        let r = f.view.running().expect("step a runs");
        assert_eq!(r.step, "a");
        assert_eq!(r.phases.len(), 1);
        assert_eq!(r.phases[0].path, ["solve"]);
        assert_eq!(r.phases[0].state, PhaseState::Running);
        assert_eq!(r.progress, None, "job work units are never drawn");
        assert_eq!(f.skipped, 0);
    }

    #[test]
    fn missing_or_truncated_stream_jsonl_shows_the_record() {
        let d = tempfile::tempdir().unwrap();
        let reg = Registry::new();
        let events = jsonl(&[begin("a"), end("a"), begin("b"), end("b"), begin("c")]);
        write(d.path(), "events.jsonl", &events);
        // No stream.jsonl at all.
        let mut f = Follower::new(&reg, d.path());
        f.poll(10);
        assert_eq!(names(&results(&mut f)), ["a", "b"]);
        assert_eq!(f.view.running().expect("c runs").step, "c");
        // A live file cut in the middle of a line, then replaced by a shorter one.
        let live = jsonl(&[
            live_begin("c", 1),
            live_phase("c", true),
            live_phase("c", false),
        ]);
        write(d.path(), "stream.jsonl", &live[..live.len() - 20]);
        f.poll(20);
        write(d.path(), "stream.jsonl", "{");
        f.poll(30);
        assert_eq!(f.view.running().expect("c still runs").step, "c");
        assert_eq!(f.view.status().k, 3);
        assert!(results(&mut f).is_empty(), "the record is not read twice");
        assert_eq!(f.skipped, 0, "damage in the live file is silent");
    }

    #[test]
    fn live_truncation_keeps_the_running_step() {
        let d = tempfile::tempdir().unwrap();
        let reg = Registry::new();
        write(d.path(), "events.jsonl", &jsonl(&[begin("a")]));
        write(
            d.path(),
            "stream.jsonl",
            &jsonl(&[live_begin("a", 1), live_phase("a", true)]),
        );
        let mut f = Follower::new(&reg, d.path());
        f.poll(10);
        assert_eq!(f.view.running().unwrap().phases.len(), 1);
        write(d.path(), "stream.jsonl", "x");
        f.poll(20);
        let r = f.view.running().expect("a still runs");
        assert_eq!(r.phases[0].state, PhaseState::Running, "{:?}", r.phases);
        assert_eq!(f.view.status().k, 1);
    }

    #[test]
    fn events_truncation_restarts_the_view() {
        let d = tempfile::tempdir().unwrap();
        let reg = Registry::new();
        let long = jsonl(&[begin("a"), end("a"), begin("b"), end("b")]);
        write(d.path(), "events.jsonl", &long);
        let mut f = Follower::new(&reg, d.path());
        f.poll(10);
        assert_eq!(names(&results(&mut f)), ["a", "b"]);
        // A shorter file replaces it: the old steps no longer count.
        write(d.path(), "events.jsonl", &jsonl(&[begin("q")]));
        assert!(f.poll(20), "a restart asks for another poll");
        assert!(f.view.running().is_none());
        f.poll(30);
        assert_eq!(f.view.running().expect("q runs").step, "q");
        assert_eq!(f.view.status().k, 1, "counted from the start again");
        assert!(
            results(&mut f).is_empty(),
            "the old steps are not printed again"
        );
    }

    #[test]
    fn a_bad_record_line_is_counted_and_shown() {
        let d = tempfile::tempdir().unwrap();
        let reg = Registry::new();
        let mut text = String::from("not json\n{\"step\":\"a\",\"kind\":\"no_such\"}\n");
        text += &jsonl(&[begin("a")]);
        write(d.path(), "events.jsonl", &text);
        let mut f = Follower::new(&reg, d.path());
        f.poll(10);
        assert_eq!(f.skipped, 2);
        assert_eq!(f.view.status().skipped, 2);
        assert_eq!(f.view.running().expect("the good line counts").step, "a");
    }

    #[test]
    fn a_finished_run_read_in_one_poll_has_the_times_of_the_live_file() {
        let d = tempfile::tempdir().unwrap();
        let reg = Registry::new();
        write(
            d.path(),
            "events.jsonl",
            &jsonl(&[begin("a"), end("a"), begin("b"), end("b")]),
        );
        write(
            d.path(),
            "stream.jsonl",
            &jsonl(&[
                live_begin("a", 100),
                live_end("a", 1_100),
                live_begin("b", 1_200),
                live_end("b", 1_450),
            ]),
        );
        let mut f = Follower::new(&reg, d.path());
        // The watcher clock is far from the live scale; only the differences count.
        f.poll(50_000);
        let r = results(&mut f);
        assert_eq!(
            r,
            [("a".to_owned(), Some(1_000)), ("b".to_owned(), Some(250))]
        );
    }

    #[test]
    fn a_record_without_live_lines_has_no_elapsed_time() {
        let d = tempfile::tempdir().unwrap();
        let reg = Registry::new();
        write(
            d.path(),
            "events.jsonl",
            &jsonl(&[begin("a"), end("a"), begin("b")]),
        );
        let mut f = Follower::new(&reg, d.path());
        f.poll(7_000);
        assert_eq!(results(&mut f), [("a".to_owned(), None)], "never a false 0");
        assert_eq!(f.view.status().elapsed_ms, None);
        assert_eq!(f.view.running().expect("b runs").began_ms, 7_000);
    }
}
