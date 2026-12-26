//! The loop of `siliconcraft run`: one main thread that draws, one thread for the session, one that
//! reads keys and one that waits for signals.
//!
//! The main thread runs [`main_loop`]: it waits on one channel ([`UiMsg`]) for a key, a
//! message of the session or the next frame deadline, whichever comes first, feeds the
//! [`View`], and draws. The session runs on one scoped thread ([`engine_thread`]), which
//! builds its sinks there (a `Sink` is not `Send`), sends the record and the live events
//! over the channel and gets lines back ([`EngineMsg`]). A line typed while a step runs is
//! queued here and sent when the session is idle. The input thread polls crossterm every
//! 50 ms and stops on a flag; it never blocks in a read. The terminal guard
//! ([`super::Guard`]) turns SIGTERM and SIGHUP into flags the loop reads each turn. A SIGTERM
//! cancels the running step, as a SIGINT does, and the process exits with `128 + SIGTERM` once
//! the session has ended the step (a step that keeps what it reached, like `route.detailed`,
//! writes it); a second SIGTERM or a SIGINT while that cancel is pending leaves at once. On
//! SIGHUP and on a panic of the main thread ([`install_panic_exit`]) the terminal is restored
//! and the process exits at once, with no join, so a step that never checks its job cannot
//! hold the process.
//!
//! Without a terminal the same loop runs with a surface that does not draw; it still
//! samples the work of the running step into `stream.jsonl`.

// The threads and the clock of the loop belong to the UI, never to a result.
#![allow(clippy::disallowed_methods, reason = "the TUI is not a result")]

use std::collections::{HashMap, VecDeque};
use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender, TryRecvError};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::run::Front;
use crossterm::event::{Event as TermEvent, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::{Rect, Size};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use sc_api::diag::Diagnostic;
use sc_api::event::{Event, Metric};
use sc_app::Registry;
use sc_app::session::CancelHandle;
use sc_app::sink::Sink;
use sc_app::stream::file::StreamWriter;
use sc_app::stream::{SpanKind, StreamEvent, StreamListener};
use sc_kernel::job::Progress;

use super::catalog::Catalog;
use super::composer::{Composer, ComposerAction};
use super::draw::{
    Motion, draw_live, draw_status, footer_context, history_lines_with, live_height,
};
use super::engine::{Control, Engine, Out};
use super::frame::FrameClock;
use super::terminal::{Frame, InlineTerminal};
use super::trace_pane::{TracePane, TraceSink};
use crate::plain::PlainOut;
use crate::snippet::Snippets;
use crate::view::{HistoryItem, View};

/// The longest wait of the loop, so the work of a step is sampled and a quiet loop stays
/// responsive.
const TICK: Duration = Duration::from_millis(100);
/// How often the input thread looks for a key.
const INPUT_POLL: Duration = Duration::from_millis(50);
/// The rows of the trace pane.
const TRACE_ROWS: u16 = 8;
/// The most messages handled before the screen is drawn again.
const BATCH: usize = 2_000;
/// The messages the channel to the loop holds. A session that sends faster than the loop
/// takes waits, so memory does not grow with the record while the screen lags.
const UI_CHANNEL: usize = 4_096;

const SIGINT: i32 = 2;
const SIGTERM: i32 = 15;

/// A message to the main loop.
pub(crate) enum UiMsg {
    Key(KeyEvent),
    Paste(String),
    Resize(u16, u16),
    /// An event of the record.
    Record(Event),
    /// An event of the stream.
    Live(StreamEvent),
    /// The number of events of the stream the session dropped as bad.
    BadEvents(u64),
    /// The run directory is claimed: its writer of `stream.jsonl`, if any, and the header.
    Opened {
        live: Option<Arc<StreamWriter>>,
        run_dir: Option<String>,
        /// The thread count of the run (`run.threads`, 0 resolved to the cores).
        threads: u32,
    },
    /// Text of a built-in or the output of a step.
    Text(String),
    /// A help page or list with SGR escapes for bold, colour and dim (see `sgr.rs`).
    Page(String),
    /// A diagnostic outside the record (a bad line, a run that did not start).
    Diag(Box<Diagnostic>),
    /// The RTL of the design, before the events of a step that has a span diagnostic.
    Rtl(sc_app::sink::RtlText),
    /// The session waits for a line.
    Idle,
    /// The session ended with this exit code.
    Done(i32),
}

/// A message to the session thread.
pub(crate) enum EngineMsg {
    Line(String),
    Quit,
}

/// How the main loop ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Exit {
    /// The session ended: exit with this code after the threads are joined.
    Code(i32),
    /// Leave now with this code, restoring the terminal and joining nothing.
    Now(i32),
}

/// What `siliconcraft run` was asked to do.
pub(crate) struct Request {
    pub reg: Arc<Registry>,
    pub cat: Arc<Catalog>,
    /// The front end that drives the session: the steps of a flow, or a script.
    pub front: Front,
    /// Stay at the prompt after the flow (or with no flow).
    pub interactive: bool,
    pub print_output: bool,
    pub color: bool,
    /// The trace filter (`--trace`), checked already.
    pub trace: Option<String>,
    pub build: String,
    /// A sink the session thread builds first (tests).
    #[cfg(test)]
    pub test_sink: Option<fn() -> Box<dyn Sink>>,
}

/// What the loop starts besides the session: the input thread.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Ext {
    pub input: bool,
}

/// The signals the loop reads each turn: the flags of the terminal guard.
pub(crate) trait Signals {
    /// `128 + SIGHUP` once SIGHUP arrived.
    fn pending_hangup(&self) -> Option<i32>;
    /// True once per SIGTERM.
    fn take_terminate(&self) -> bool;
    /// True once per SIGINT.
    fn take_interrupt(&self) -> bool;
}

impl Signals for super::Guard {
    fn pending_hangup(&self) -> Option<i32> {
        super::Guard::pending_hangup(self)
    }

    fn take_terminate(&self) -> bool {
        super::Guard::take_terminate(self)
    }

    fn take_interrupt(&self) -> bool {
        super::Guard::take_interrupt(self)
    }
}

/// No signals (tests).
pub(crate) struct NoSignals;

impl Signals for NoSignals {
    fn pending_hangup(&self) -> Option<i32> {
        None
    }

    fn take_terminate(&self) -> bool {
        false
    }

    fn take_interrupt(&self) -> bool {
        false
    }
}

/// Where the loop draws.
pub(crate) trait Surface {
    /// False for plain mode: the session then prints plain lines itself.
    fn draws(&self) -> bool;
    /// Writes finished rows into the scrollback.
    ///
    /// # Errors
    /// The error of the terminal.
    fn insert(&mut self, lines: &[Line<'static>]) -> io::Result<()>;
    /// Redraws the pinned area.
    ///
    /// # Errors
    /// The error of the terminal.
    fn draw(&mut self, app: &App, now_ms: u64) -> io::Result<()>;
    fn resize(&mut self, _size: Size) {}
    /// Gives the terminal back. Safe to call twice.
    fn restore(&mut self);
    /// Messages a test injects after each turn of the loop.
    fn script(&mut self, _app: &App) -> Vec<UiMsg> {
        Vec::new()
    }
}

/// The state of the main loop.
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent flags of the loop, each read on its own"
)]
pub(crate) struct App {
    pub view: View,
    pub composer: Option<Composer>,
    /// Lines typed while the session was busy, oldest first.
    pub queue: VecDeque<String>,
    /// The session runs a line (or the flow) and takes no new one.
    pub busy: bool,
    /// A cancel was asked for the running step.
    pub cancelling: bool,
    /// A SIGTERM arrived: the process leaves with `128 + SIGTERM` once the session ended the
    /// running step.
    pub terminating: bool,
    /// The run directory, for the context row.
    run_dir: String,
    pub trace: Option<TracePane>,
    pub show_trace: bool,
    motion: Motion,
    interactive: bool,
    cancel: CancelHandle,
    to_engine: Sender<EngineMsg>,
    live: Option<Arc<StreamWriter>>,
    last_sample: Option<(String, Progress)>,
    /// Rows for the scrollback that are not view rows (text, diagnostics outside the record).
    extra: Vec<Line<'static>>,
    /// The sources of the snippets of diagnostics; it holds the RTL of the design once the
    /// session offered it.
    snippets: Snippets,
    /// Text for standard output after the terminal is restored (batch mode).
    pub out: Vec<String>,
    /// Diagnostics for standard error after the terminal is restored (plain mode).
    pub diags: Vec<Diagnostic>,
    quitting: bool,
    draws: bool,
    build: String,
    /// Set when the session thread has ended, by whatever way.
    engine_gone: Arc<AtomicBool>,
    /// The live events [`UiLive`] dropped; shown with the bad events.
    live_dropped: Arc<AtomicU64>,
    /// The bad events the session counted, without the dropped live events.
    bad_base: u64,
}

impl App {
    fn new(
        reg: &Registry,
        composer: Option<Composer>,
        trace: Option<TracePane>,
        cancel: CancelHandle,
        to_engine: Sender<EngineMsg>,
        draws: bool,
        build: String,
    ) -> App {
        App {
            view: View::new(reg),
            interactive: composer.is_some(),
            composer,
            queue: VecDeque::new(),
            busy: true,
            cancelling: false,
            terminating: false,
            run_dir: String::new(),
            trace,
            show_trace: false,
            motion: Motion::from_env(),
            cancel,
            to_engine,
            live: None,
            last_sample: None,
            extra: Vec::new(),
            snippets: Snippets::new(),
            out: Vec::new(),
            diags: Vec::new(),
            quitting: false,
            draws,
            build,
            engine_gone: Arc::new(AtomicBool::new(false)),
            live_dropped: Arc::new(AtomicU64::new(0)),
            bad_base: 0,
        }
    }

    /// The bad events of the session and the live events dropped, as one number.
    fn show_bad_events(&mut self) {
        let n = self.bad_base + self.live_dropped.load(Ordering::Relaxed);
        self.view.set_bad_events(n);
    }

    /// The step the composer names as running.
    fn running_step(&self) -> Option<String> {
        if !self.busy {
            return None;
        }
        Some(
            self.view
                .running()
                .map_or_else(|| self.view.status().step.clone(), |r| r.step.clone()),
        )
    }

    fn send(&mut self, line: String) {
        self.busy = true;
        // A session that is gone ends the loop through `Done` or a closed channel.
        let _ = self.to_engine.send(EngineMsg::Line(line));
    }

    fn request_cancel(&mut self) {
        if self.busy {
            self.cancel.request();
            self.cancelling = true;
        }
    }

    /// A SIGTERM: the first cancels the running step and the loop leaves once the session ended
    /// it; a second one while that cancel is pending, or one while the session is idle, leaves
    /// at once.
    fn terminate(&mut self) -> Option<Exit> {
        if self.terminating || !self.busy {
            return Some(Exit::Now(128 + SIGTERM));
        }
        self.terminating = true;
        self.request_cancel();
        None
    }

    /// A cancel asked for while one is pending leaves at once: the step does not check its
    /// job, and the user wants out.
    fn cancel_or_leave(&mut self) -> Option<Exit> {
        if self.cancelling {
            return Some(Exit::Now(128 + SIGINT));
        }
        self.request_cancel();
        None
    }

    fn key(&mut self, k: KeyEvent) -> Option<Exit> {
        let step = self.running_step();
        let Some(c) = &mut self.composer else {
            // Batch mode: Esc or Ctrl-C cancels the running step; a second one leaves.
            let ctrl_c =
                k.code == KeyCode::Char('c') && k.modifiers.contains(KeyModifiers::CONTROL);
            if k.kind != KeyEventKind::Release && (ctrl_c || k.code == KeyCode::Esc) {
                return self.cancel_or_leave();
            }
            return None;
        };
        c.set_running(step.as_deref());
        match c.handle_key(k) {
            ComposerAction::None => {}
            ComposerAction::Submit(line) => {
                self.view.typed(&line);
                if self.busy {
                    self.queue.push_back(line);
                } else {
                    self.send(line);
                }
            }
            ComposerAction::Cancel => return self.cancel_or_leave(),
            ComposerAction::Quit if self.cancelling => return Some(Exit::Now(128 + SIGINT)),
            ComposerAction::Quit => {
                self.queue.clear();
                self.request_cancel();
                self.quitting = true;
                let _ = self.to_engine.send(EngineMsg::Quit);
            }
            ComposerAction::ToggleTrace => self.show_trace = !self.show_trace,
        }
        None
    }

    /// Takes one message; `Some` ends the loop.
    pub(crate) fn handle(&mut self, msg: UiMsg, t_ms: u64) -> Option<Exit> {
        match msg {
            UiMsg::Key(k) => return self.key(k),
            UiMsg::Paste(s) => {
                if let Some(c) = &mut self.composer {
                    c.paste(&s);
                }
            }
            UiMsg::Resize(..) => {}
            UiMsg::Record(e) => self.view.record(&e, t_ms),
            UiMsg::Live(e) => {
                self.view.live(&e, t_ms);
                self.show_bad_events();
            }
            UiMsg::BadEvents(n) => {
                self.bad_base = n;
                self.show_bad_events();
            }
            UiMsg::Opened {
                live,
                run_dir,
                threads,
            } => {
                self.live = live;
                if let Some(dir) = &run_dir {
                    self.run_dir.clone_from(dir);
                }
                if self.draws
                    && let Some(dir) = run_dir
                {
                    self.view.header(&self.build, &dir, threads);
                }
            }
            UiMsg::Text(t) => {
                if self.interactive {
                    self.extra
                        .extend(t.lines().map(|l| Line::raw(crate::plain::clean(l))));
                } else {
                    self.out.push(t);
                }
            }
            UiMsg::Page(t) => {
                if self.interactive {
                    self.extra.extend(super::sgr::lines(&t));
                } else {
                    self.out.push(super::sgr::strip(&t));
                }
            }
            UiMsg::Diag(d) => {
                if self.draws {
                    self.extra.extend(history_lines_with(
                        &HistoryItem::Diag(d),
                        0,
                        &mut self.snippets,
                    ));
                } else {
                    self.diags.push(*d);
                }
            }
            UiMsg::Rtl(r) => self.snippets.set_rtl(&r),
            UiMsg::Idle => {
                self.busy = false;
                self.cancelling = false;
                if self.terminating {
                    return Some(Exit::Code(128 + SIGTERM));
                }
                if !self.quitting
                    && let Some(line) = self.queue.pop_front()
                {
                    self.send(line);
                }
            }
            UiMsg::Done(code) => {
                if self.cancelling {
                    self.view.flush_held();
                }
                return Some(Exit::Code(if self.terminating {
                    128 + SIGTERM
                } else {
                    code
                }));
            }
        }
        None
    }

    /// Reads the work of the running step and writes it into the view and `stream.jsonl`
    /// when it changed.
    fn sample(&mut self) {
        let Some((step, p)) = self.cancel.job_progress() else {
            return;
        };
        let running = self.view.running().is_some_and(|r| r.step == step);
        if !running || self.last_sample.as_ref() == Some(&(step.clone(), p)) {
            return;
        }
        if let Some(w) = &self.live {
            w.sample(&step, p);
        }
        self.last_sample = Some((step, p));
    }

    /// The rows for the scrollback since the last call.
    fn take_lines(&mut self) -> Vec<Line<'static>> {
        let mut lines = Vec::new();
        for item in self.view.take_history() {
            lines.extend(history_lines_with(&item, 0, &mut self.snippets));
        }
        lines.append(&mut self.extra);
        lines
    }
}

/// The short note above the composer, right-aligned: a pending cancel and the queued lines.
fn note(app: &App) -> Option<String> {
    let mut parts = Vec::new();
    if app.cancelling {
        parts.push(app.running_step().map_or_else(
            || "cancel requested".to_owned(),
            |s| format!("cancel requested for {s}"),
        ));
    }
    if !app.queue.is_empty() {
        parts.push(format!("queued: {}", app.queue.len()));
    }
    (!parts.is_empty()).then(|| parts.join(" \u{b7} "))
}

/// The rows the pinned area wants at `width` on a screen of `screen_rows` rows.
pub(crate) fn app_height(app: &App, width: u16, screen_rows: u16) -> u16 {
    let mut h = live_height(&app.view, width, screen_rows);
    if app.show_trace && app.trace.is_some() {
        h += TRACE_ROWS;
    }
    if note(app).is_some() {
        h += 1;
    }
    h += app.composer.as_ref().map_or(1, |c| c.height(width));
    h
}

/// Draws the pinned area: the live area, the trace pane, the note, the composer with its
/// context and hint rows (or the status line without a composer), top to bottom. What does
/// not fit is cut from the top.
pub(crate) fn draw_app(f: &mut Frame, app: &App, now_ms: u64, screen_rows: u16) {
    let area = f.area();
    if area.is_empty() {
        return;
    }
    let mut bottom = area.bottom();
    let mut take = |h: u16| {
        let h = h.min(bottom.saturating_sub(area.y));
        bottom -= h;
        Rect::new(area.x, bottom, area.width, h)
    };
    let composer = app
        .composer
        .as_ref()
        .map(|c| (c, take(c.height(area.width))));
    let status = composer.is_none().then(|| take(1));
    let notice = note(app).map(|t| (t, take(1)));
    let trace = (app.show_trace && app.trace.is_some()).then(|| take(TRACE_ROWS));
    let live = take(live_height(&app.view, area.width, screen_rows));
    draw_live(f, live, &app.view, now_ms, app.motion);
    if let (Some(t), Some(r)) = (&app.trace, trace) {
        t.draw(f, r);
    }
    if let Some((text, r)) = notice {
        let text = format!("{text} ");
        let w = u16::try_from(text.chars().count())
            .unwrap_or(r.width)
            .min(r.width);
        let style = Style::default().add_modifier(Modifier::DIM);
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(text, style))),
            Rect::new(r.right() - w, r.y, w, r.height),
        );
    }
    if let Some((c, r)) = composer {
        let ctx = footer_context(&app.view, now_ms, &app.run_dir);
        c.draw(f, r, &ctx);
    }
    if let Some(r) = status {
        draw_status(f, r, &app.view, now_ms);
    }
}

/// The size of the last resize in `msgs`.
fn last_resize(msgs: &[UiMsg]) -> Option<Size> {
    msgs.iter().rev().find_map(|m| match m {
        UiMsg::Resize(w, h) => Some(Size::new(*w, *h)),
        _ => None,
    })
}

/// The terminal of `siliconcraft run`: the pinned area is always on the bottom rows of the screen.
fn pinned_terminal<W: Write>(w: W, size: Size, cursor_row: u16) -> InlineTerminal<W> {
    InlineTerminal::new(w, size, cursor_row).anchor_bottom()
}

/// The surface of a real terminal.
pub(crate) struct TermSurface {
    term: InlineTerminal<io::Stdout>,
    paste: bool,
    /// Whether a resize asks the terminal for the cursor row. Turned off for good after one
    /// answer that fails or takes longer than [`SLOW_QUERY`]: the crossterm query waits up to
    /// two seconds for a terminal that does not answer, and the UI thread must not stall again.
    ask_cursor: bool,
}

/// An answer to the cursor query slower than this stops the queries.
const SLOW_QUERY: Duration = Duration::from_millis(250);

impl TermSurface {
    /// The terminal on standard output, with the viewport at `cursor_row`. Turns on raw
    /// mode, and bracketed paste when `paste` is set.
    ///
    /// # Errors
    /// The error of the terminal.
    pub(crate) fn new(size: Size, cursor_row: u16, paste: bool) -> io::Result<TermSurface> {
        crossterm::terminal::enable_raw_mode()?;
        let mut out = io::stdout();
        if paste {
            crossterm::execute!(out, crossterm::event::EnableBracketedPaste)?;
        }
        Ok(TermSurface {
            term: pinned_terminal(out, size, cursor_row),
            paste,
            ask_cursor: true,
        })
    }
}

impl TermSurface {
    /// See [`InlineTerminal::keep_screen_when`].
    pub(crate) fn keep_screen_when(&mut self, flag: Arc<AtomicBool>) {
        self.term.keep_screen_when(flag);
    }
}

impl Surface for TermSurface {
    fn draws(&self) -> bool {
        true
    }

    fn insert(&mut self, lines: &[Line<'static>]) -> io::Result<()> {
        self.term.insert_history(lines)
    }

    fn draw(&mut self, app: &App, now_ms: u64) -> io::Result<()> {
        let width = self.term.viewport().width;
        let rows = self.term.screen_rows();
        self.term.set_viewport_height(app_height(app, width, rows));
        self.term.draw(|f| draw_app(f, app, now_ms, rows))
    }

    fn resize(&mut self, size: Size) {
        // Where the terminal left the cursor tells how it moved the rows. Without an answer
        // the viewport keeps its distance from the bottom (`resize_to` with no row).
        let mut row = None;
        if self.ask_cursor {
            let began = Instant::now();
            row = crossterm::cursor::position().ok().map(|(_, y)| y);
            if row.is_none() || began.elapsed() > SLOW_QUERY {
                self.ask_cursor = false;
            }
        }
        self.term.resize_to(size, row);
    }

    fn restore(&mut self) {
        if self.paste {
            let _ = crossterm::execute!(
                self.term.writer_mut(),
                crossterm::event::DisableBracketedPaste
            );
            self.paste = false;
        }
        let _ = self.term.restore();
    }
}

/// The surface of plain mode: nothing is drawn.
pub(crate) struct Headless;

impl Surface for Headless {
    fn draws(&self) -> bool {
        false
    }

    fn insert(&mut self, _lines: &[Line<'static>]) -> io::Result<()> {
        Ok(())
    }

    fn draw(&mut self, _app: &App, _now_ms: u64) -> io::Result<()> {
        Ok(())
    }

    fn restore(&mut self) {}
}

/// Installs a panic hook over the one of the guard: a panic on the calling thread (the UI)
/// runs the hook of the guard (it restores the terminal and prints the panic), cancels the
/// running step and exits with 101 at once, joining no thread. A panic on another thread
/// only runs the previous hook (the kernel turns the panic of a task into a diagnostic).
/// Dropping the guard puts its own previous hook back.
pub(crate) fn install_panic_exit(cancel: CancelHandle) {
    let ui = std::thread::current().id();
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        prev(info);
        if std::thread::current().id() == ui {
            cancel.request();
            std::process::exit(101);
        }
    }));
}

/// Sends the record to the main loop.
struct UiSink(SyncSender<UiMsg>);

impl Sink for UiSink {
    fn rtl(&mut self, rtl: &sc_app::sink::RtlText) {
        let _ = self.0.send(UiMsg::Rtl(rtl.clone()));
    }

    fn events(&mut self, events: &[Event]) -> Result<(), Diagnostic> {
        for e in events {
            let _ = self.0.send(UiMsg::Record(e.clone()));
        }
        Ok(())
    }

    fn metrics(&mut self, _metrics: &[Metric]) -> Result<(), Diagnostic> {
        // The view has the copies of the live channel already.
        Ok(())
    }
}

/// Sends the live events to the main loop. A listener call runs under the lock of its slot in
/// the run, so a call that waits holds up every worker thread that reports a unit or a count.
/// So the events that workers send never wait: a unit's open and a count go with `try_send`
/// and are dropped (and counted, `dropped`) when the channel is full; the close of an open that
/// was delivered is never dropped, it waits in a short list and goes before the next event.
/// The close of an open that was dropped is dropped. While closes wait, a unit open is dropped
/// (tracing reuses span ids, so it must not overtake a close of the same id). The other events
/// (steps, phases, rows, stops) come from the step thread in order, send the waiting closes
/// first and wait while the channel is full. The slot lock
/// serialises the calls, so the mutex below is never contended.
struct UiLive {
    tx: SyncSender<UiMsg>,
    /// The events dropped, shown with the bad events of the status line.
    dropped: Arc<AtomicU64>,
    state: Mutex<UiLiveState>,
}

#[derive(Default)]
struct UiLiveState {
    /// The open units by id: whether the open was delivered. At most `MAX_OPEN_UNITS`.
    units: HashMap<u64, bool>,
    /// The closes of delivered opens that found the channel full. At most `MAX_OPEN_UNITS`.
    pending: VecDeque<StreamEvent>,
}

/// The open units, and the pending closes, that [`UiLive`] holds.
const MAX_OPEN_UNITS: usize = 4_096;

impl UiLive {
    fn new(tx: SyncSender<UiMsg>, dropped: Arc<AtomicU64>) -> Self {
        Self {
            tx,
            dropped,
            state: Mutex::new(UiLiveState::default()),
        }
    }

    /// Sends without waiting; counts the event when it is dropped.
    fn try_send(&self, e: &StreamEvent) -> bool {
        let sent = self.tx.try_send(UiMsg::Live(e.clone())).is_ok();
        if !sent {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
        sent
    }

    /// Sends without waiting and without counting: the caller keeps the event.
    fn try_send_quiet(&self, e: &StreamEvent) -> bool {
        self.tx.try_send(UiMsg::Live(e.clone())).is_ok()
    }

    /// Sends the pending closes, in order, while the channel has room.
    fn flush(&self, st: &mut UiLiveState) {
        while let Some(e) = st.pending.front() {
            if self.tx.try_send(UiMsg::Live(e.clone())).is_err() {
                break;
            }
            st.pending.pop_front();
        }
    }
}

impl StreamListener for UiLive {
    fn event(&self, e: &StreamEvent) {
        let mut st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        self.flush(&mut st);
        match e {
            StreamEvent::Open {
                id,
                span: SpanKind::Unit { .. },
                ..
            } => {
                if st.units.len() >= MAX_OPEN_UNITS {
                    self.dropped.fetch_add(1, Ordering::Relaxed);
                } else if !st.pending.is_empty() {
                    // A pending close may carry this id (tracing reuses ids): the open must
                    // not overtake it. Dropped and counted; its close is dropped too.
                    self.dropped.fetch_add(1, Ordering::Relaxed);
                    st.units.insert(*id, false);
                } else {
                    let delivered = self.try_send(e);
                    st.units.insert(*id, delivered);
                }
            }
            StreamEvent::Close { id, .. } if st.units.contains_key(id) => {
                if st.units.remove(id) == Some(true) && !self.try_send_quiet(e) {
                    if st.pending.len() < MAX_OPEN_UNITS {
                        st.pending.push_back(e.clone());
                    } else {
                        self.dropped.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
            StreamEvent::Count { .. } => {
                self.try_send(e);
            }
            _ => {
                // The step thread may wait: the pending closes go first, so a later span
                // that reuses an id is never closed by a stale close.
                let pending = std::mem::take(&mut st.pending);
                drop(st);
                for p in pending {
                    let _ = self.tx.send(UiMsg::Live(p));
                }
                let _ = self.tx.send(UiMsg::Live(e.clone()));
            }
        }
    }
}

/// The text and the diagnostics of the engine, to the main loop.
struct UiOut(SyncSender<UiMsg>, bool);

impl Out for UiOut {
    fn styled(&self) -> bool {
        self.1
    }

    fn page(&mut self, text: &str) {
        let msg = if self.1 {
            UiMsg::Page(text.to_owned())
        } else {
            UiMsg::Text(text.to_owned())
        };
        let _ = self.0.send(msg);
    }

    fn text(&mut self, text: &str) {
        let _ = self.0.send(UiMsg::Text(text.to_owned()));
    }

    fn diag(&mut self, d: Diagnostic) {
        let _ = self.0.send(UiMsg::Diag(Box::new(d)));
    }
}

/// Tells the user (the warning `APP0424`) that `stream.jsonl` reached its size cap, at the end of
/// a run, for the drawn and the plain run alike.
fn report_stream_cap(out: &mut impl Out, stream: Option<&StreamWriter>) {
    if let Some(note) = stream.and_then(StreamWriter::capped) {
        out.diag(note);
    }
}

/// What the session thread needs besides the request.
struct EngineEnv {
    tx: SyncSender<UiMsg>,
    rx: Receiver<EngineMsg>,
    cancel: CancelHandle,
    /// Plain output goes here when the loop does not draw.
    plain: Option<Box<dyn Write + Send>>,
    trace: Option<TraceSink>,
    /// Set when the thread ends, also by a panic.
    gone: Arc<AtomicBool>,
    /// See `App::live_dropped`.
    live_dropped: Arc<AtomicU64>,
}

/// Sets its flag when dropped, so the loop learns that the session thread ended even if it
/// sent no `Done`.
struct SetOnDrop(Arc<AtomicBool>);

impl Drop for SetOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// The thread count a run uses: `run.threads` of the flow and `--set`, 0 meaning the cores.
fn run_threads(reg: &Registry, front: &Front) -> u32 {
    let empty = sc_app::flow::Flow {
        knobs: toml::Table::new(),
        steps: Vec::new(),
    };
    let (flow, set) = match front {
        Front::Flow(inv) => (&inv.flow, &inv.opts.set),
        Front::Script(inv) => (&empty, &inv.opts.set),
    };
    let set = sc_app::resolve::resolve(reg, flow, set)
        .ok()
        .and_then(|r| match r.global().get("run.threads") {
            Some(sc_api::knob::KnobValue::Int(n)) => u32::try_from(*n).ok(),
            _ => None,
        })
        .unwrap_or(0);
    if set > 0 {
        return set;
    }
    std::thread::available_parallelism().map_or(1, |n| u32::try_from(n.get()).unwrap_or(u32::MAX))
}

/// The session thread: runs [`session`] and turns a panic that escapes it (outside a
/// command, which the session catches as `KRN0004`: opening the run, a sink, the lock) into
/// `APP0421` with the panic text and exit code 101. The panic hook of the guard prints
/// nothing for this thread, so this is where the text reaches the user.
fn engine_thread(req: Request, env: EngineEnv) {
    let _gone = SetOnDrop(Arc::clone(&env.gone));
    let tx = env.tx.clone();
    let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| session(req, env)));
    if let Err(payload) = ran {
        let text = payload
            .downcast_ref::<&str>()
            .map(|s| (*s).to_owned())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "a panic without a message".to_owned());
        let _ = tx.send(UiMsg::Diag(Box::new(Diagnostic::new(
            sc_app::codes::SESSION_PANICKED,
            format!("the session of `siliconcraft run` panicked: {text}"),
        ))));
        let _ = tx.send(UiMsg::Done(101));
    }
}

/// The session: opens the run, runs the flow, then lines until `Quit`.
#[allow(
    clippy::too_many_lines,
    reason = "one session: open, run, the lines, and the end of the run in order"
)]
fn session(req: Request, env: EngineEnv) {
    let EngineEnv {
        tx,
        rx,
        cancel,
        plain,
        trace,
        gone: _,
        live_dropped: env_dropped,
    } = env;
    let threads = run_threads(&req.reg, &req.front);
    let mut out = UiOut(tx.clone(), plain.is_none() && req.color);
    let fail = |out: &mut UiOut, d: Diagnostic| {
        out.diag(d);
        let _ = tx.send(UiMsg::Done(1));
    };
    // The output is the same for every front end: the live view when drawn, the plain lines else.
    let drawn = plain.is_none();
    let live: Vec<Arc<dyn StreamListener>> = if drawn {
        vec![Arc::new(UiLive::new(tx.clone(), Arc::clone(&env_dropped)))]
    } else {
        Vec::new()
    };
    let make_sinks = {
        let (reg, tx, color) = (Arc::clone(&req.reg), tx.clone(), req.color);
        #[cfg(test)]
        let test_sink = req.test_sink;
        move || {
            let mut extra: Vec<Box<dyn Sink>> = Vec::new();
            #[cfg(test)]
            if let Some(make) = test_sink {
                extra.push(make());
            }
            match plain {
                Some(w) => extra.push(Box::new(PlainOut::new(w, color, View::new(&reg)))),
                None => extra.push(Box::new(UiSink(tx))),
            }
            extra
        }
    };
    let inv = match req.front {
        Front::Flow(inv) => inv,
        Front::Script(inv) => {
            let root = inv.run_dir.clone();
            if let Some(root) = &root {
                let also = trace.map(|t| Box::new(t) as Box<dyn Write + Send>);
                if let Err(d) = start_recording(root, req.trace.as_deref(), also) {
                    return fail(&mut out, d);
                }
            }
            // The writer of `stream.jsonl` goes to the loop, which adds the live samples of the
            // running step to it, as for a flow.
            let writer: Arc<std::sync::Mutex<Option<Arc<StreamWriter>>>> = Arc::default();
            let opened = {
                let (tx, run_dir) = (tx.clone(), root.as_ref().map(|p| p.display().to_string()));
                let writer = Arc::clone(&writer);
                move |live: Option<Arc<StreamWriter>>| {
                    writer
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .clone_from(&live);
                    let _ = tx.send(UiMsg::Opened {
                        live,
                        run_dir,
                        threads,
                    });
                }
            };
            let done = sc_tcl::execute_with(
                Arc::clone(&req.reg),
                inv,
                make_sinks,
                live,
                cancel,
                sc_tcl::TclLimits::default(),
                opened,
            );
            if let Err(w) = sc_app::phases::write_run(root.as_deref()) {
                out.diag(w);
            }
            let stream = writer
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take();
            report_stream_cap(&mut out, stream.as_deref());
            let code = match done {
                Ok((report, _)) => {
                    if req.print_output
                        && let Some(text) = crate::run::last_output_text(&report)
                    {
                        out.text(&text);
                    }
                    i32::from(report.error.is_some())
                }
                Err(d) => {
                    out.diag(d);
                    1
                }
            };
            let _ = tx.send(UiMsg::Done(code));
            return;
        }
    };
    let opened = match Engine::open(
        Arc::clone(&req.reg),
        Arc::clone(&req.cat),
        inv,
        make_sinks(),
        live,
        cancel,
    ) {
        Ok(o) => o,
        Err(d) => return fail(&mut out, d),
    };
    let mut engine = opened.engine;
    let root = engine.root().map(std::path::Path::to_path_buf);
    let stream = opened.live.clone();
    let _ = tx.send(UiMsg::Opened {
        live: opened.live,
        run_dir: root.as_ref().map(|p| p.display().to_string()),
        threads,
    });
    if let Some(root) = &root {
        let also = trace.map(|t| Box::new(t) as Box<dyn Write + Send>);
        if let Err(d) = start_recording(root, req.trace.as_deref(), also) {
            let _ = engine.finish();
            return fail(&mut out, d);
        }
    }
    let started = engine.start();
    let _ = tx.send(UiMsg::BadEvents(engine.bad_events()));
    let report = match started {
        Ok(r) => r,
        Err(d) => {
            let _ = engine.finish();
            return fail(&mut out, d);
        }
    };
    if !req.interactive {
        let mut code = report.as_ref().map_or(0, |r| i32::from(!r.ok));
        if req.print_output
            && let Some(r) = &report
            && let Some((step, value)) = r.outputs.last()
            && r.steps.last().is_some_and(|(last, _)| last == step)
            && let Ok(pretty) = serde_json::to_string_pretty(value)
        {
            out.text(&format!("{pretty}\n"));
        }
        if let Err(w) = sc_app::phases::write_run(root.as_deref()) {
            out.diag(w);
        }
        report_stream_cap(&mut out, stream.as_deref());
        if let Err(d) = engine.finish() {
            out.diag(d);
            code = 1;
        }
        let _ = tx.send(UiMsg::Done(code));
        return;
    }
    let _ = tx.send(UiMsg::Idle);
    while let Ok(msg) = rx.recv() {
        match msg {
            EngineMsg::Line(l) => {
                let control = engine.exec(&l, &mut out);
                let _ = tx.send(UiMsg::BadEvents(engine.bad_events()));
                if control == Control::Quit {
                    break;
                }
                let _ = tx.send(UiMsg::Idle);
            }
            EngineMsg::Quit => break,
        }
    }
    if let Err(w) = sc_app::phases::write_run(root.as_deref()) {
        out.diag(w);
    }
    report_stream_cap(&mut out, stream.as_deref());
    let code = match engine.finish() {
        Ok(()) => 0,
        Err(d) => {
            out.diag(d);
            1
        }
    };
    let _ = tx.send(UiMsg::Done(code));
}

/// Installs the subscriber of a run and starts the phase recording. The phase layer is part of
/// every registry that `trace` builds, so a run with a run directory installs one even without
/// a trace filter; with one, the text layer writes `trace.log` of `root` (and to `also`).
fn start_recording(
    root: &std::path::Path,
    filter: Option<&str>,
    also: Option<Box<dyn Write + Send>>,
) -> Result<(), Diagnostic> {
    match filter {
        Some(f) => {
            sc_app::trace::init_subscriber_with(
                Some(f),
                Some(&root.join("trace.log")),
                false,
                also,
            )?;
        }
        None => sc_app::trace::init_subscriber(None, None, false)?,
    }
    sc_app::phases::begin_run(Some(root));
    Ok(())
}

/// Reads terminal events until `stop` is set, polling so it never blocks in a read.
fn input_thread(tx: &SyncSender<UiMsg>, stop: &AtomicBool) {
    while !stop.load(Ordering::SeqCst) {
        match crossterm::event::poll(INPUT_POLL) {
            Ok(true) => {}
            Ok(false) => continue,
            Err(_) => return,
        }
        let msg = match crossterm::event::read() {
            Ok(TermEvent::Key(k)) => UiMsg::Key(k),
            Ok(TermEvent::Paste(s)) => UiMsg::Paste(s),
            Ok(TermEvent::Resize(w, h)) => UiMsg::Resize(w, h),
            Ok(_) => continue,
            Err(_) => return,
        };
        if tx.send(msg).is_err() {
            return;
        }
    }
}

/// The main loop. Returns how it ended. The signal flags are read each turn: SIGHUP leaves at
/// once; SIGINT cancels the running step and a second one leaves; SIGTERM cancels the running
/// step and leaves with `128 + SIGTERM` when the session has ended it (at once when the
/// session is idle), and a second SIGTERM or a SIGINT while that cancel is pending leaves at
/// once.
pub(crate) fn main_loop(
    app: &mut App,
    rx: &Receiver<UiMsg>,
    surface: &mut dyn Surface,
    signals: &dyn Signals,
) -> Exit {
    let exit = turns(app, rx, surface, signals);
    app.view.end_run();
    // Whatever way the loop ends, the rows it has taken reach the scrollback.
    let lines = app.take_lines();
    let _ = surface.insert(&lines);
    exit
}

/// How long a turn waits for a message. A drawing surface waits for the next frame
/// deadline; one that never draws has no frame to wait for (its clock keeps a request
/// that only a draw clears) and waits for the regular tick.
fn turn_wait(clock: &FrameClock, draws: bool, now: Instant) -> Duration {
    if !draws {
        return TICK;
    }
    clock
        .next_deadline()
        .map_or(TICK, |d| d.saturating_duration_since(now))
        .min(TICK)
}

/// The turns of [`main_loop`] until it ends.
fn turns(
    app: &mut App,
    rx: &Receiver<UiMsg>,
    surface: &mut dyn Surface,
    signals: &dyn Signals,
) -> Exit {
    let mut clock = FrameClock::new();
    loop {
        if let Some(code) = signals.pending_hangup() {
            app.request_cancel();
            return Exit::Now(code);
        }
        if signals.take_terminate()
            && let Some(exit) = app.terminate()
        {
            return exit;
        }
        if signals.take_interrupt()
            && let Some(exit) = app.cancel_or_leave()
        {
            return exit;
        }
        let wait = turn_wait(&clock, surface.draws(), Instant::now());
        let mut msgs = Vec::new();
        match rx.recv_timeout(wait) {
            Ok(m) => {
                msgs.push(m);
                while msgs.len() < BATCH
                    && let Ok(m) = rx.try_recv()
                {
                    msgs.push(m);
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Exit::Code(1),
        }
        let t = clock.elapsed_ms();
        if !msgs.is_empty() {
            clock.request_in(0);
        }
        // A drag sends many sizes at once; only the last is applied, so the cursor row the
        // terminal reports belongs to the size the viewport takes.
        if let Some(size) = last_resize(&msgs) {
            surface.resize(size);
        }
        for m in msgs {
            if let Some(exit) = app.handle(m, t) {
                return exit;
            }
        }
        // The session thread has ended: take what it sent (its `Done` among it, if any)
        // until the channel is empty; without a `Done` the run failed.
        if app.engine_gone.load(Ordering::SeqCst) {
            loop {
                match rx.try_recv() {
                    Ok(m) => {
                        if let Some(exit) = app.handle(m, t) {
                            return exit;
                        }
                    }
                    Err(TryRecvError::Empty | TryRecvError::Disconnected) => {
                        return Exit::Code(1);
                    }
                }
            }
        }
        app.sample();
        if surface.draws() {
            let step = app.running_step();
            if let Some(c) = &mut app.composer {
                c.set_running(step.as_deref());
            }
            let lines = app.take_lines();
            if !lines.is_empty() {
                let _ = surface.insert(&lines);
                clock.request_in(0);
            }
            if clock.next_deadline().is_some_and(|d| d <= Instant::now()) {
                let now = clock.elapsed_ms();
                if surface.draw(app, now).is_err() {
                    // The terminal is gone (a closed window): the input thread may never
                    // come back from its poll, so leave without a join, like on SIGHUP.
                    app.request_cancel();
                    return Exit::Now(1);
                }
                clock.drawn();
                clock.set_animating(app.view.running().is_some());
            }
        } else {
            // Plain mode prints on the session thread; the rows here are dropped.
            let _ = app.take_lines();
        }
        for m in surface.script(app) {
            if let Some(exit) = app.handle(m, clock.elapsed_ms()) {
                return exit;
            }
        }
    }
}

/// Runs `siliconcraft run` on `surface` and returns the exit code. Plain output (no drawing) goes to
/// `plain_err`; the output of the last step (`--print-output`) and the diagnostics outside
/// the record are returned for the caller to print after the terminal is restored.
pub(crate) fn run_app(
    req: Request,
    surface: &mut dyn Surface,
    plain_err: Option<Box<dyn Write + Send>>,
    ext: Ext,
    cancel: &CancelHandle,
    background: Option<(u8, u8, u8)>,
    signals: &dyn Signals,
) -> (i32, Vec<String>, Vec<Diagnostic>) {
    let (tx, rx) = mpsc::sync_channel::<UiMsg>(UI_CHANNEL);
    let (etx, erx) = mpsc::channel::<EngineMsg>();
    let interactive = req.interactive;
    let draws = surface.draws();
    let pane = (draws && req.trace.is_some()).then(TracePane::new);
    let composer = interactive
        .then(|| Composer::new(Box::new(SharedCatalog(Arc::clone(&req.cat))), background));
    let mut app = App::new(
        &req.reg,
        composer,
        pane.clone(),
        cancel.clone(),
        etx,
        draws,
        req.build.clone(),
    );
    let stop = AtomicBool::new(false);
    let env = EngineEnv {
        tx: tx.clone(),
        rx: erx,
        cancel: cancel.clone(),
        plain: if draws { None } else { plain_err },
        trace: pane.as_ref().map(TracePane::sink),
        gone: Arc::clone(&app.engine_gone),
        live_dropped: Arc::clone(&app.live_dropped),
    };
    std::thread::scope(|s| {
        s.spawn(move || engine_thread(req, env));
        if ext.input {
            let tx = tx.clone();
            let stop = &stop;
            s.spawn(move || input_thread(&tx, stop));
        }
        drop(tx);
        let ended = main_loop(&mut app, &rx, surface, signals);
        // A thread that waits to send gets an error now and ends, so the join below cannot
        // wait on a full channel.
        drop(rx);
        match ended {
            Exit::Now(code) => {
                surface.restore();
                std::process::exit(code);
            }
            Exit::Code(code) => {
                surface.restore();
                stop.store(true, Ordering::SeqCst);
                // The session ends when the sender of lines is dropped.
                let App { out, diags, .. } = app;
                (code, out, diags)
            }
        }
    })
}

/// The catalog as the completer of the composer.
struct SharedCatalog(Arc<Catalog>);

impl super::composer::Completer for SharedCatalog {
    fn complete(&self, line: &str, pos: usize) -> Vec<super::composer::Candidate> {
        self.0.complete(line, pos)
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test code"
)]
mod tests {
    #[test]
    fn a_stream_at_its_cap_gives_the_warning_to_the_user() {
        let dir = tempfile::tempdir().unwrap();
        let w = StreamWriter::create_now(&dir.path().join("stream.jsonl")).unwrap();
        w.set_max_bytes(10);
        sc_app::stream::StreamListener::event(
            &w,
            &sc_app::stream::StreamEvent::Count {
                step: "s".into(),
                span: None,
                done: 1,
                total: 2,
            },
        );
        let (tx, rx) = std::sync::mpsc::sync_channel(4);
        report_stream_cap(&mut UiOut(tx.clone(), false), Some(&w));
        match rx.try_recv() {
            Ok(UiMsg::Diag(d)) => assert_eq!(d.code().as_str(), "APP0424"),
            _ => panic!("no warning"),
        }
        let plain = StreamWriter::create_now(&dir.path().join("other.jsonl")).unwrap();
        report_stream_cap(&mut UiOut(tx, false), Some(&plain));
        assert!(rx.try_recv().is_err());
    }

    use std::sync::atomic::AtomicUsize;

    use ratatui::buffer::Buffer;
    use sc_api::command::{Command, CommandKind, CommandMeta, Registry as _, Stability};
    use sc_api::knob::Knobs as _;
    use sc_app::Registry;
    use sc_app::flow::Flow;
    use sc_app::knobs::{DiagKnobs, RunKnobs};
    use sc_app::prepare::RunOptions;
    use sc_app::run::Invocation;
    use sc_cmd_base::BuildId;
    use sc_kernel::Ctx;
    use sc_worker::Workers;
    use schemars::JsonSchema;
    use serde::Deserialize;

    use super::*;

    #[derive(Deserialize, JsonSchema)]
    struct NoParams {}

    /// A surface that never draws blocks for the tick: the fresh clock has a draw
    /// request in the past, which only a draw clears, and it must not make the loop spin.
    #[test]
    fn non_drawing_surface_waits_for_the_tick() {
        let start = Instant::now();
        let clock = FrameClock::starting_at(start);
        let now = start + Duration::from_secs(1);
        assert_eq!(turn_wait(&clock, false, now), TICK);
        // A drawing surface keeps its frame pacing: the overdue draw is due at once.
        assert_eq!(turn_wait(&clock, true, now), Duration::ZERO);
    }

    fn meta(id: &'static str) -> CommandMeta {
        CommandMeta::new(
            id,
            "A test command.",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_stub_help()
    }

    /// Waits until the flag is set, and never checks its job.
    struct Wait(Arc<AtomicBool>);

    impl Command<Ctx> for Wait {
        type Params = NoParams;
        type Output = ();

        fn meta(&self) -> CommandMeta {
            meta("t.wait")
        }

        fn run(&self, _: &mut Ctx, _: NoParams) -> Result<(), Diagnostic> {
            while !self.0.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(5));
            }
            Ok(())
        }
    }

    /// Ends at once. Counts the runs that started while `t.wait` was still held.
    struct Quick(Arc<AtomicBool>, Arc<AtomicUsize>);

    impl Command<Ctx> for Quick {
        type Params = NoParams;
        type Output = ();

        fn meta(&self) -> CommandMeta {
            meta("t.quick")
        }

        fn run(&self, _: &mut Ctx, _: NoParams) -> Result<(), Diagnostic> {
            if !self.0.load(Ordering::SeqCst) {
                self.1.fetch_add(1, Ordering::SeqCst);
            }
            Ok(())
        }
    }

    /// Panics: the session catches it as `KRN0004`.
    struct Boom;

    impl Command<Ctx> for Boom {
        type Params = NoParams;
        type Output = ();

        fn meta(&self) -> CommandMeta {
            meta("t.boom")
        }

        fn run(&self, _: &mut Ctx, _: NoParams) -> Result<(), Diagnostic> {
            panic!("a command panics");
        }
    }

    /// Records many metrics, live copies included.
    struct Flood;

    impl Command<Ctx> for Flood {
        type Params = NoParams;
        type Output = ();

        fn meta(&self) -> CommandMeta {
            meta("t.flood")
        }

        fn run(&self, ctx: &mut Ctx, _: NoParams) -> Result<(), Diagnostic> {
            for i in 0..FLOOD {
                ctx.env
                    .events
                    .metric(Some(i), "flood", f64::from(i % 97) * 0.5);
            }
            Ok(())
        }
    }

    const FLOOD: u32 = 20_000;

    /// Runs of `t.quick` that started while `t.wait` was held (shared by the registry).
    static EARLY: std::sync::LazyLock<Arc<AtomicUsize>> =
        std::sync::LazyLock::new(|| Arc::new(AtomicUsize::new(0)));

    fn build() -> BuildId {
        BuildId::from_parts("0.0.0", Some("0123456789ab"), false)
    }

    fn registry(release: &Arc<AtomicBool>) -> Arc<Registry> {
        let mut r = Registry::new();
        for k in sc_app::codes::registered() {
            for t in k.codes {
                r.add_codes(t);
            }
        }
        r.add_knobs(RunKnobs::defs());
        r.add_knobs(DiagKnobs::defs());
        r.add(Box::new(Wait(Arc::clone(release))));
        r.add(Box::new(Quick(Arc::clone(release), Arc::clone(&EARLY))));
        r.add(Box::new(Boom));
        r.add(Box::new(Flood));
        Arc::new(r.finish().unwrap())
    }

    fn request(reg: &Arc<Registry>, run_dir: &std::path::Path) -> Request {
        Request {
            reg: Arc::clone(reg),
            cat: Arc::new(Catalog::new(reg, &build())),
            front: Front::Flow(Invocation {
                flow: Flow {
                    knobs: toml::Table::new(),
                    steps: Vec::new(),
                },
                opts: RunOptions {
                    from: None,
                    to: None,
                    set: Vec::new(),
                    hermetic: false,
                    python: false,
                    build: build(),
                    workers: Workers::default(),
                },
                run_dir: Some(run_dir.to_path_buf()),
                input_run: None,
                sarif: None,
                notes: Vec::new(),
            }),
            interactive: true,
            print_output: false,
            color: false,
            trace: None,
            build: build().text,
            test_sink: None,
        }
    }

    fn flow_of(req: Request) -> Invocation {
        match req.front {
            Front::Flow(i) => i,
            Front::Script(_) => unreachable!(),
        }
    }

    fn flow_mut(req: &mut Request) -> &mut Invocation {
        match &mut req.front {
            Front::Flow(i) => i,
            Front::Script(_) => unreachable!(),
        }
    }

    fn key(code: KeyCode) -> UiMsg {
        UiMsg::Key(KeyEvent::new(code, KeyModifiers::NONE))
    }

    fn ctrl(c: char) -> UiMsg {
        UiMsg::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL))
    }

    /// The keys of typing `line` and Enter.
    fn typed(line: &str) -> Vec<UiMsg> {
        let mut v: Vec<UiMsg> = line.chars().map(|c| key(KeyCode::Char(c))).collect();
        v.push(key(KeyCode::Enter));
        v
    }

    /// The text of one draw of the pinned area, 80 columns wide.
    fn render(app: &App, now_ms: u64) -> String {
        let h = app_height(app, 80, 60).max(1);
        let area = Rect::new(0, 0, 80, h);
        let mut buf = Buffer::empty(area);
        let mut f = Frame::new(area, &mut buf);
        draw_app(&mut f, app, now_ms, 60);
        (0..h)
            .map(|y| {
                (0..80)
                    .map(|x| buf[(x, y)].symbol().to_owned())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    type Step = Box<dyn FnMut(&App, &Seen) -> (Vec<UiMsg>, bool)>;

    /// What the scripted surface saw.
    #[derive(Default)]
    struct Seen {
        inserted: Vec<String>,
        draws: Vec<String>,
    }

    /// A surface that renders into a buffer and runs a script of steps; each step returns
    /// the messages to inject and whether it is done.
    struct Script {
        seen: Seen,
        steps: VecDeque<Step>,
        started: Instant,
        release: Arc<AtomicBool>,
    }

    impl Script {
        fn new(release: &Arc<AtomicBool>, steps: Vec<Step>) -> Script {
            Script {
                seen: Seen::default(),
                steps: steps.into(),
                started: Instant::now(),
                release: Arc::clone(release),
            }
        }

        fn inserted(&self) -> String {
            self.seen.inserted.join("\n")
        }
    }

    impl Surface for Script {
        fn draws(&self) -> bool {
            true
        }

        fn insert(&mut self, lines: &[Line<'static>]) -> io::Result<()> {
            for l in lines {
                self.seen.inserted.push(l.to_string());
            }
            Ok(())
        }

        fn draw(&mut self, app: &App, now_ms: u64) -> io::Result<()> {
            self.seen.draws.push(render(app, now_ms));
            Ok(())
        }

        fn restore(&mut self) {}

        fn script(&mut self, app: &App) -> Vec<UiMsg> {
            // A test that hangs fails instead: give up after 60 s.
            if self.started.elapsed() > Duration::from_secs(60) {
                self.release.store(true, Ordering::SeqCst);
                self.steps.clear();
                return vec![ctrl('d')];
            }
            let Some(step) = self.steps.front_mut() else {
                return Vec::new();
            };
            let (msgs, done) = step(app, &self.seen);
            if done {
                self.steps.pop_front();
            }
            msgs
        }
    }

    fn idle_then(line: &'static str) -> Step {
        Box::new(move |app, _| {
            if app.busy {
                (Vec::new(), false)
            } else {
                (typed(line), true)
            }
        })
    }

    fn when_running(then: Vec<UiMsg>) -> Step {
        let mut then = Some(then);
        Box::new(move |app, _| {
            if app.view.running().is_some() {
                (then.take().unwrap_or_default(), true)
            } else {
                (Vec::new(), false)
            }
        })
    }

    fn when_inserted(text: &'static str, then: Vec<UiMsg>) -> Step {
        let mut then = Some(then);
        Box::new(move |_, seen| {
            if seen.inserted.iter().any(|l| l.contains(text)) {
                (then.take().unwrap_or_default(), true)
            } else {
                (Vec::new(), false)
            }
        })
    }

    #[test]
    fn queued_line_runs_after_the_step() {
        let release = Arc::new(AtomicBool::new(false));
        let reg = registry(&release);
        let dir = tempfile::tempdir().unwrap();
        let r = Arc::clone(&release);
        let mut turns = 0;
        let steps: Vec<Step> = vec![
            idle_then("t.wait"),
            when_running(typed("t.quick")),
            // Hold the running step a few turns after the line was typed, then let it end.
            Box::new(move |_, _| {
                turns += 1;
                if turns < 20 {
                    return (Vec::new(), false);
                }
                r.store(true, Ordering::SeqCst);
                (Vec::new(), true)
            }),
            when_inserted("\u{2713} s2", vec![ctrl('d')]),
        ];
        let early = EARLY.load(Ordering::SeqCst);
        let mut surface = Script::new(&release, steps);
        let (code, _, diags) = run_app(
            request(&reg, &dir.path().join("run")),
            &mut surface,
            None,
            Ext { input: false },
            &CancelHandle::default(),
            None,
            &NoSignals,
        );
        assert_eq!(code, 0, "{diags:?}");
        // The engine started the queued step only after the running one was let go.
        assert_eq!(
            EARLY.load(Ordering::SeqCst),
            early,
            "t.quick ran while t.wait held"
        );
        let text = surface.inserted();
        let typed_at = text.find("t.quick").unwrap();
        let s1 = text.find("\u{2713} s1").expect("s1 ran");
        let s2 = text.find("\u{2713} s2").expect("s2 ran");
        assert!(typed_at < s1 && s1 < s2, "{text}");
        let events = std::fs::read_to_string(dir.path().join("run/events.jsonl")).unwrap();
        let s1_end = events
            .lines()
            .position(|l| l.contains("\"s1\"") && l.contains("step_end"));
        let s2_begin = events
            .lines()
            .position(|l| l.contains("\"s2\"") && l.contains("step_begin"));
        assert!(s1_end.is_some() && s2_begin.is_some(), "{events}");
        assert!(s1_end < s2_begin, "{events}");
    }

    #[test]
    fn cancel_of_a_step_that_never_checks_keeps_the_ui_alive() {
        let release = Arc::new(AtomicBool::new(false));
        let reg = registry(&release);
        let dir = tempfile::tempdir().unwrap();
        let cancelled_at = Arc::new(AtomicUsize::new(0));
        let at = Arc::clone(&cancelled_at);
        let r = Arc::clone(&release);
        let steps: Vec<Step> = vec![
            idle_then("t.wait"),
            when_running(vec![key(KeyCode::Esc)]),
            Box::new(move |app, seen| {
                if at.load(Ordering::SeqCst) == 0 {
                    at.store(seen.draws.len().max(1), Ordering::SeqCst);
                }
                // The UI keeps drawing while the step ignores the cancel.
                let after = seen.draws.len() - at.load(Ordering::SeqCst);
                if app.cancelling && after >= 5 {
                    r.store(true, Ordering::SeqCst);
                    (Vec::new(), true)
                } else {
                    (Vec::new(), false)
                }
            }),
            when_inserted(" s1", Vec::new()),
            // Ctrl-D while the cancel is still pending would leave at once (exit 130).
            Box::new(|app, _| {
                if app.busy {
                    (Vec::new(), false)
                } else {
                    (vec![ctrl('d')], true)
                }
            }),
        ];
        let mut surface = Script::new(&release, steps);
        let (code, _, diags) = run_app(
            request(&reg, &dir.path().join("run")),
            &mut surface,
            None,
            Ext { input: false },
            &CancelHandle::default(),
            None,
            &NoSignals,
        );
        assert_eq!(code, 0, "{diags:?}");
        let from = cancelled_at.load(Ordering::SeqCst);
        assert!(from > 0, "the cancel was seen");
        assert!(
            surface.seen.draws[from..]
                .iter()
                .any(|d| d.contains("cancel requested")),
            "{:?}",
            surface.seen.draws.last()
        );
        // The step that never checks its job ends normally.
        let text = surface.inserted();
        assert!(text.contains("\u{2713} s1"), "{text}");
    }

    /// The row of the composer on a screen that shows the pinned area of `app` under the
    /// history it printed: the row with the placeholder of the empty box.
    fn composer_row(screen: &super::super::test_screen::Screen) -> usize {
        let rows = screen.rows();
        let found: Vec<usize> = rows
            .iter()
            .enumerate()
            .filter(|(_, r)| r.contains("type a command"))
            .map(|(i, _)| i)
            .collect();
        assert_eq!(found.len(), 1, "{rows:?}");
        found[0]
    }

    /// The composer is on the same screen row whatever a command printed, and after a
    /// resize it is on the bottom rows of the new screen again.
    /// The text of the history rows of an app that got a span diagnostic of the file `R/a.sv`
    /// after `msgs`.
    fn span_rows(msgs: Vec<UiMsg>) -> String {
        let (tx, _rx) = mpsc::channel();
        let reg = registry(&Arc::new(AtomicBool::new(false)));
        let mut app = App::new(
            &reg,
            None,
            None,
            CancelHandle::default(),
            tx,
            true,
            String::new(),
        );
        for m in msgs {
            app.handle(m, 0);
        }
        let d = Diagnostic::new(sc_frontend_code(), "a span").at(sc_api::diag::Location::Span {
            file: "R/a.sv".into(),
            start: 12,
            end: 18,
        });
        let ev = |body| Event {
            step: "s1".into(),
            body,
        };
        app.handle(
            UiMsg::Record(ev(sc_api::event::EventBody::StepBegin {
                command: "t.cmd".into(),
                pipeline: None,
            })),
            0,
        );
        app.handle(
            UiMsg::Record(ev(sc_api::event::EventBody::Diagnostic {
                task: None,
                seq: 0,
                diagnostic: Box::new(d),
            })),
            0,
        );
        app.view.flush_held();
        app.take_lines()
            .iter()
            .map(|l| {
                l.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn sc_frontend_code() -> sc_api::diag::Code {
        sc_api::diag::Code::warning("RTL0402")
    }

    fn rtl() -> sc_app::sink::RtlText {
        sc_app::sink::RtlText::from_files(vec![(
            "R/a.sv".into(),
            "module a;\n  wire w;\nendmodule\n".into(),
        )])
        .unwrap()
    }

    #[test]
    fn the_rtl_of_the_design_draws_the_snippet_in_the_history() {
        let rows = span_rows(vec![UiMsg::Rtl(rtl())]);
        assert!(rows.contains("R/a.sv:2:3"), "{rows}");
        assert!(rows.contains("wire w;"), "{rows}");
        assert!(!rows.contains("bytes"), "{rows}");
        // without it the logical path is on no disk
        let rows = span_rows(Vec::new());
        assert!(rows.contains("R/a.sv bytes 12..18"), "{rows}");
    }

    #[test]
    fn the_ui_sink_sends_the_rtl_to_the_loop() {
        let (tx, rx) = mpsc::sync_channel::<UiMsg>(UI_CHANNEL);
        sc_app::sink::Sink::rtl(&mut UiSink(tx), &rtl());
        match rx.try_recv() {
            Ok(UiMsg::Rtl(r)) => {
                assert_eq!(r.text("R/a.sv"), Some("module a;\n  wire w;\nendmodule\n"));
            }
            _ => panic!("the sink sent no RTL"),
        }
    }

    #[test]
    fn the_history_folds_repeated_diagnostics_of_a_step() {
        let (tx, _rx) = mpsc::channel();
        let reg = registry(&Arc::new(AtomicBool::new(false)));
        let mut app = App::new(
            &reg,
            None,
            None,
            CancelHandle::default(),
            tx,
            true,
            String::new(),
        );
        let ev = |body| {
            UiMsg::Record(Event {
                step: "s1".into(),
                body,
            })
        };
        let diag = |d: Diagnostic| {
            ev(sc_api::event::EventBody::Diagnostic {
                task: None,
                seq: 0,
                diagnostic: Box::new(d),
            })
        };
        let warn = |n: u32| {
            diag(
                Diagnostic::new(sc_api::diag::Code::warning("RTL0402"), format!("w{n}"))
                    .with_payload(serde_json::json!({ "slang": "UnnamedGenerate" })),
            )
        };
        let err = |n: u32| {
            diag(Diagnostic::new(
                sc_api::diag::Code::error("RTL0001"),
                format!("e{n}"),
            ))
        };
        for m in [
            ev(sc_api::event::EventBody::StepBegin {
                command: "t.cmd".into(),
                pipeline: None,
            }),
            warn(1),
            warn(2),
            err(1),
            warn(3),
            warn(4),
            warn(5),
            err(2),
            ev(sc_api::event::EventBody::StepEnd {
                status: sc_api::event::StepStatus::Ok,
                backends: std::collections::BTreeMap::new(),
            }),
        ] {
            app.handle(m, 0);
        }
        let rows: Vec<String> = app
            .take_lines()
            .iter()
            .map(|l| {
                l.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
            })
            .collect();
        let rows = rows.join("\n");
        assert!(rows.contains("warning[RTL0402]: w1"), "{rows}");
        assert!(
            rows.contains("warning[RTL0402]: w2") && rows.contains("warning[RTL0402]: w3"),
            "{rows}"
        );
        assert!(!rows.contains("w4") && !rows.contains("w5"), "{rows}");
        assert!(
            rows.contains("error[RTL0001]: e1") && rows.contains("error[RTL0001]: e2"),
            "{rows}"
        );
        assert!(
            rows.contains("note: 2 more RTL0402 (UnnamedGenerate) in the run record"),
            "{rows}"
        );
    }

    #[test]
    fn the_composer_row_does_not_depend_on_the_output() {
        use super::super::test_screen::Screen;
        let (tx, _rx) = mpsc::channel();
        let reg = registry(&Arc::new(AtomicBool::new(false)));
        let cat = Arc::new(Catalog::new(&reg, &build()));
        let composer = Composer::new(Box::new(SharedCatalog(cat)), None);
        let mut app = App::new(
            &reg,
            Some(composer),
            None,
            CancelHandle::default(),
            tx,
            true,
            String::new(),
        );
        app.handle(UiMsg::Idle, 0);
        let size = Size::new(60, 20);
        let mut term = pinned_terminal(Vec::new(), size, 4);
        let mut screen = Screen::new(60, 20);
        screen.put_line(0, "$ siliconcraft run -i");
        screen.set_cursor(1, 0);
        let mut fed = 0;
        let mut show = |app: &mut App, term: &mut InlineTerminal<Vec<u8>>, screen: &mut Screen| {
            let lines = app.take_lines();
            if !lines.is_empty() {
                term.insert_history(&lines).unwrap();
            }
            let rows = term.screen_rows();
            term.set_viewport_height(app_height(app, term.viewport().width.max(60), rows));
            term.draw(|f| draw_app(f, app, 0, rows)).unwrap();
            screen.feed(&term.writer()[fed..]);
            fed = term.writer().len();
        };
        show(&mut app, &mut term, &mut screen);
        let at_start = composer_row(&screen);
        // The composer has an empty row above and below, the hint row and the status line.
        assert_eq!(at_start, 20 - 4, "{:?}", screen.rows());

        app.handle(UiMsg::Text("{\"epoch\": 0}\n".to_owned()), 1);
        show(&mut app, &mut term, &mut screen);
        assert_eq!(composer_row(&screen), at_start, "{:?}", screen.rows());
        assert!(screen.rows().iter().any(|r| r.contains("epoch")));

        let mut long = String::new();
        for i in 0..100 {
            long.push_str("help line ");
            long.push_str(&i.to_string());
            long.push('\n');
        }
        app.handle(UiMsg::Text(long), 2);
        show(&mut app, &mut term, &mut screen);
        assert_eq!(composer_row(&screen), at_start, "{:?}", screen.rows());
        let rows = screen.rows();
        assert_eq!(rows[at_start - 2], "help line 99", "{rows:?}");

        screen.set_height(26);
        term.resize_to(Size::new(60, 26), Some(screen.cursor_row()));
        show(&mut app, &mut term, &mut screen);
        assert_eq!(composer_row(&screen), 26 - 4, "{:?}", screen.rows());
        screen.set_height(12);
        term.resize_to(Size::new(60, 12), Some(screen.cursor_row()));
        show(&mut app, &mut term, &mut screen);
        assert_eq!(composer_row(&screen), 12 - 4, "{:?}", screen.rows());
    }

    #[test]
    fn only_the_last_resize_of_a_batch_is_applied() {
        let msgs = vec![
            UiMsg::Resize(100, 8),
            key(KeyCode::Char('x')),
            UiMsg::Resize(100, 20),
            key(KeyCode::Char('y')),
        ];
        assert_eq!(last_resize(&msgs), Some(Size::new(100, 20)));
        assert_eq!(last_resize(&[key(KeyCode::Enter)]), None);
    }

    #[test]
    fn paste_goes_into_the_composer() {
        let (tx, _rx) = mpsc::channel();
        let reg = registry(&Arc::new(AtomicBool::new(false)));
        let cat = Arc::new(Catalog::new(&reg, &build()));
        let composer = Composer::new(Box::new(SharedCatalog(cat)), None);
        let mut app = App::new(
            &reg,
            Some(composer),
            None,
            CancelHandle::default(),
            tx,
            true,
            String::new(),
        );
        app.handle(UiMsg::Paste("t.quick\r\nx".to_owned()), 0);
        assert_eq!(app.composer.as_ref().unwrap().text(), "t.quick\nx");
    }

    /// What a child does on the UI thread once the step runs: `Some(keys)` when done.
    type Then = Box<dyn FnMut(&App) -> Option<Vec<UiMsg>>>;

    /// A surface on the real standard output, for the child processes.
    struct Stdout {
        term: InlineTerminal<io::Stdout>,
        then: Option<Then>,
        first: Vec<UiMsg>,
    }

    impl Surface for Stdout {
        fn draws(&self) -> bool {
            true
        }

        fn insert(&mut self, lines: &[Line<'static>]) -> io::Result<()> {
            self.term.insert_history(lines)
        }

        fn draw(&mut self, app: &App, now_ms: u64) -> io::Result<()> {
            let rows = self.term.screen_rows();
            self.term.set_viewport_height(app_height(app, 80, rows));
            self.term.draw(|f| draw_app(f, app, now_ms, rows))
        }

        fn restore(&mut self) {
            let _ = self.term.restore();
        }

        fn script(&mut self, app: &App) -> Vec<UiMsg> {
            if !app.busy && !self.first.is_empty() {
                return std::mem::take(&mut self.first);
            }
            if app.view.running().is_some()
                && let Some(f) = &mut self.then
                && let Some(keys) = f(app)
            {
                self.then = None;
                return keys;
            }
            Vec::new()
        }
    }

    /// Runs the session in this process (the child): `t.wait` never ends, and `then` runs on
    /// the UI thread once it runs.
    fn child(then: Then) -> ! {
        child_with(&Arc::new(AtomicBool::new(false)), then)
    }

    /// [`child`] with the flag that ends `t.wait`.
    fn child_with(release: &Arc<AtomicBool>, then: Then) -> ! {
        let release = Arc::clone(release);
        let reg = registry(&release);
        let dir = tempfile::tempdir().unwrap();
        let mut guard = crate::tui::Guard::install(crate::tui::stdout_sink()).unwrap();
        guard.catch_interrupt().unwrap();
        let cancel = CancelHandle::default();
        install_panic_exit(cancel.clone());
        let mut term = InlineTerminal::new(io::stdout(), Size::new(80, 24), 10);
        term.keep_screen_when(guard.keep_screen());
        let mut surface = Stdout {
            term,
            then: Some(then),
            first: typed("t.wait"),
        };
        let (code, _, _) = run_app(
            request(&reg, &dir.path().join("run")),
            &mut surface,
            None,
            Ext { input: false },
            &cancel,
            None,
            &guard,
        );
        // An exit code of the loop that is no signal is 7 here, so a test tells it apart.
        std::process::exit(if code > 128 { code } else { 7 });
    }

    /// Prints the moment the child triggers its exit, for the parent to time.
    fn mark() {
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_micros();
        println!("SC_T0={t}");
        let _ = io::stdout().flush();
    }

    /// The longest time from the mark of a child to its end. The step of a child never ends by
    /// itself, so any bound tells an exit from a wait for the step; this one holds on a loaded host.
    const EXIT_LIMIT: Duration = Duration::from_secs(30);

    /// Runs the test `name` of this binary as a child with `SC_APP_CHILD` set and returns its
    /// exit code, its standard output and the time from its mark to its end. A child that
    /// has not ended after 60 s is killed (SIGKILL; the guard catches SIGTERM) and gives no
    /// code; that is a safety, the tests ask for an end within `EXIT_LIMIT` of the mark.
    fn parent(name: &str) -> (Option<i32>, String, Duration) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stdout");
        let start = Instant::now();
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", name, "--nocapture", "--test-threads=1"])
            .env("SC_APP_CHILD", "1")
            .stdout(std::fs::File::create(&path).unwrap())
            .spawn()
            .unwrap();
        let code = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status.code();
            }
            if start.elapsed() > Duration::from_secs(60) {
                child.kill().unwrap();
                child.wait().unwrap();
                break None;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        let end = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap();
        let out = String::from_utf8_lossy(&std::fs::read(&path).unwrap()).into_owned();
        let t0 = out
            .split("SC_T0=")
            .nth(1)
            .and_then(|r| r.split(|c: char| !c.is_ascii_digit()).next())
            .and_then(|d| d.parse::<u64>().ok())
            .map(Duration::from_micros);
        let took = t0.map_or(Duration::MAX, |t0| end.saturating_sub(t0));
        (code, out, took)
    }

    fn assert_restored(out: &str) {
        assert!(
            out.contains("\x1b[r") && out.contains("\x1b[?25h"),
            "{out:?}"
        );
    }

    #[test]
    fn panic_in_the_ui_restores_and_exits_in_bounded_time() {
        const NAME: &str = "tui::app::tests::panic_in_the_ui_restores_and_exits_in_bounded_time";
        if std::env::var_os("SC_APP_CHILD").is_some() {
            child(Box::new(|_| {
                mark();
                panic!("a panic in the UI")
            }));
        }
        let (code, out, took) = parent(NAME);
        assert_eq!(code, Some(101), "{out}");
        assert_restored(&out);
        // The step never ends, so only an exit without a join ends the child.
        assert!(took < EXIT_LIMIT, "{took:?}");
    }

    #[cfg(unix)]
    #[test]
    fn a_second_sigterm_while_cancelling_restores_and_exits_143() {
        const NAME: &str =
            "tui::app::tests::a_second_sigterm_while_cancelling_restores_and_exits_143";
        if std::env::var_os("SC_APP_CHILD").is_some() {
            let mut sent = false;
            child(Box::new(move |app| {
                if !sent {
                    signal_hook::low_level::raise(signal_hook::consts::SIGTERM).unwrap();
                    sent = true;
                    return None;
                }
                // The first SIGTERM cancels the step, which never checks its job; the second
                // one leaves at once.
                if app.terminating && app.cancelling {
                    mark();
                    signal_hook::low_level::raise(signal_hook::consts::SIGTERM).unwrap();
                    return Some(Vec::new());
                }
                None
            }));
        }
        let (code, out, took) = parent(NAME);
        assert_eq!(code, Some(143), "{out}");
        assert_restored(&out);
        assert!(took < EXIT_LIMIT, "{took:?}");
    }

    #[cfg(unix)]
    #[test]
    fn sigterm_cancels_the_step_and_exits_143_once_it_ended() {
        const NAME: &str = "tui::app::tests::sigterm_cancels_the_step_and_exits_143_once_it_ended";
        if std::env::var_os("SC_APP_CHILD").is_some() {
            let release = Arc::new(AtomicBool::new(false));
            let end = Arc::clone(&release);
            let mut sent = false;
            child_with(
                &release,
                Box::new(move |app| {
                    if !sent {
                        signal_hook::low_level::raise(signal_hook::consts::SIGTERM).unwrap();
                        sent = true;
                        return None;
                    }
                    // The process waits for the step: it ends here, as a step that keeps what
                    // it reached ends on its cancel.
                    if app.terminating && app.cancelling {
                        mark();
                        end.store(true, Ordering::SeqCst);
                        return Some(Vec::new());
                    }
                    None
                }),
            );
        }
        let (code, out, took) = parent(NAME);
        assert_eq!(code, Some(143), "{out}");
        assert_restored(&out);
        // The exit came once the step ended: the cancel was pending (the mark), and a step that
        // is not released never ends (`a_second_sigterm_while_cancelling_restores_and_exits_143`).
        assert!(out.contains("cancel requested for s1"), "{out}");
        assert!(took < EXIT_LIMIT, "{took:?}");
    }

    #[test]
    fn a_second_cancel_while_cancelling_exits_130() {
        const NAME: &str = "tui::app::tests::a_second_cancel_while_cancelling_exits_130";
        if std::env::var_os("SC_APP_CHILD").is_some() {
            child(Box::new(|_| {
                mark();
                Some(vec![key(KeyCode::Esc), ctrl('c')])
            }));
        }
        let (code, out, took) = parent(NAME);
        assert_eq!(code, Some(130), "{out}");
        assert_restored(&out);
        assert!(took < EXIT_LIMIT, "{took:?}");
    }

    #[cfg(unix)]
    #[test]
    fn sigint_cancels_and_a_second_exits_130() {
        const NAME: &str = "tui::app::tests::sigint_cancels_and_a_second_exits_130";
        if std::env::var_os("SC_APP_CHILD").is_some() {
            let mut sent = false;
            child(Box::new(move |app| {
                let kill = || {
                    let pid = std::process::id().to_string();
                    let ok = std::process::Command::new("kill")
                        .args(["-INT", &pid])
                        .status()
                        .unwrap();
                    assert!(ok.success());
                };
                if !sent {
                    kill();
                    sent = true;
                    return None;
                }
                // The first SIGINT turned into a cancel request; the second one leaves.
                if app.cancelling {
                    mark();
                    kill();
                    return Some(Vec::new());
                }
                None
            }));
        }
        let (code, out, took) = parent(NAME);
        assert_eq!(code, Some(130), "{out}");
        assert_restored(&out);
        assert!(took < EXIT_LIMIT, "{took:?}");
    }

    #[test]
    fn the_loop_ends_when_the_session_thread_is_gone() {
        // A sender stays alive (the input thread), so the channel never closes.
        let (tx, rx) = mpsc::sync_channel::<UiMsg>(4);
        let (done_tx, done_rx) = mpsc::channel();
        // On its own thread, so a loop that never ends fails the test instead of hanging it.
        std::thread::spawn(move || {
            let (etx, _erx) = mpsc::channel();
            let reg = registry(&Arc::new(AtomicBool::new(false)));
            let mut app = App::new(
                &reg,
                None,
                None,
                CancelHandle::default(),
                etx,
                false,
                String::new(),
            );
            app.engine_gone.store(true, Ordering::SeqCst);
            let ended = main_loop(&mut app, &rx, &mut Headless, &NoSignals);
            let _ = done_tx.send(ended);
        });
        let ended = done_rx.recv_timeout(Duration::from_secs(5));
        assert_eq!(ended, Ok(Exit::Code(1)));
        drop(tx);
    }

    #[test]
    fn the_header_has_the_threads_of_the_run() {
        let reg = registry(&Arc::new(AtomicBool::new(false)));
        let dir = tempfile::tempdir().unwrap();
        let mut inv = flow_of(request(&reg, dir.path()));
        let cores =
            std::thread::available_parallelism().map_or(1, |n| u32::try_from(n.get()).unwrap());
        assert_eq!(
            run_threads(&reg, &Front::Flow(flow_of(request(&reg, dir.path())))),
            cores,
            "0 is all cores"
        );
        inv.opts.set = vec![sc_cmd_base::parse_set("run.threads=3").unwrap()];
        assert_eq!(run_threads(&reg, &Front::Flow(inv)), 3);
    }

    #[test]
    fn live_events_wait_while_the_loop_lags() {
        let (tx, rx) = mpsc::sync_channel::<UiMsg>(2);
        let live = UiLive::new(tx, Arc::default());
        let sent = AtomicUsize::new(0);
        let event = StreamEvent::StepBegin {
            step: "s1".into(),
            command: "t.quick".into(),
        };
        std::thread::scope(|s| {
            s.spawn(|| {
                for _ in 0..3 {
                    live.event(&event);
                    sent.fetch_add(1, Ordering::SeqCst);
                }
            });
            std::thread::sleep(Duration::from_millis(200));
            assert_eq!(sent.load(Ordering::SeqCst), 2, "the third send waits");
            assert!(rx.recv().is_ok());
        });
        assert_eq!(sent.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn unit_events_never_wait_for_a_lagging_loop() {
        let (tx, rx) = mpsc::sync_channel::<UiMsg>(2);
        let live = UiLive::new(tx, Arc::default());
        let unit = |id: u64| StreamEvent::Open {
            step: "s1".into(),
            id,
            parent: Some(1),
            span: SpanKind::Unit {
                key: format!("m{id}"),
            },
        };
        let (done_tx, done_rx) = mpsc::channel();
        // On its own thread, so a send that waits fails the test instead of hanging it.
        std::thread::scope(|s| {
            s.spawn(|| {
                for id in 10..20 {
                    live.event(&unit(id));
                    live.event(&StreamEvent::Close {
                        step: "s1".into(),
                        id,
                    });
                }
                let _ = done_tx.send(());
            });
            assert!(
                done_rx.recv_timeout(Duration::from_secs(5)).is_ok(),
                "a unit event waited for the loop"
            );
        });
        // The channel holds two events; the opens that found it full were dropped and counted,
        // and so were their closes.
        assert_eq!(live.dropped.load(Ordering::Relaxed), 9);
        assert!(rx.try_recv().is_ok());
        assert!(rx.try_recv().is_ok());
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn a_count_on_a_full_channel_does_not_hold_up_a_unit() {
        sc_app::trace::ensure_subscriber();
        let (tx, rx) = mpsc::sync_channel::<UiMsg>(2);
        let dropped = Arc::new(AtomicU64::new(0));
        let listener = Arc::new(UiLive::new(tx, Arc::clone(&dropped)));
        let run = sc_app::stream::RunLayer::register(sc_app::stream::next_run_id(), vec![listener]);
        let live = sc_api::live::Live::for_step(
            run.id(),
            "s1".to_owned(),
            "t.quick",
            &["p"],
            &[],
            &[("p", "things")],
        );
        // The step and the phase fill the channel.
        let phase = live.phase("p");
        let mut rx = Some(rx);
        let (done_tx, done_rx) = mpsc::channel();
        std::thread::scope(|s| {
            for i in 0..2u32 {
                let (live, done) = (&live, done_tx.clone());
                s.spawn(move || {
                    live.progress(u64::from(i) + 1, 10);
                    let _unit = live.unit("m");
                    let _ = done.send(());
                });
            }
            let ok = (0..2).all(|_| done_rx.recv_timeout(Duration::from_secs(5)).is_ok());
            // A thread that waits is freed by the closed channel, then the test fails.
            if !ok {
                drop(rx.take());
            }
            assert!(ok, "a worker waited for the loop");
        });
        assert!(dropped.load(Ordering::Relaxed) > 0, "the count was dropped");
        // The closes of the phase and the step are ordered events and wait for room: end the
        // loop first.
        drop(rx.take());
        drop(phase);
    }

    #[test]
    fn dropped_live_events_add_to_the_bad_events_of_the_status_line() {
        let reg = registry(&Arc::new(AtomicBool::new(false)));
        let (etx, _erx) = mpsc::channel();
        let mut app = App::new(
            &reg,
            None,
            None,
            CancelHandle::default(),
            etx,
            false,
            String::new(),
        );
        app.live_dropped.fetch_add(3, Ordering::SeqCst);
        app.handle(UiMsg::BadEvents(2), 0);
        assert_eq!(app.view.status().bad_events, 5);
        app.live_dropped.fetch_add(1, Ordering::SeqCst);
        let begin = StreamEvent::StepBegin {
            step: "s1".into(),
            command: "t.quick".into(),
        };
        app.handle(UiMsg::Live(begin), 0);
        assert_eq!(app.view.status().bad_events, 6);
    }

    #[test]
    fn a_close_that_found_the_channel_full_reaches_the_view() {
        let reg = registry(&Arc::new(AtomicBool::new(false)));
        let (etx, _erx) = mpsc::channel();
        let mut app = App::new(
            &reg,
            None,
            None,
            CancelHandle::default(),
            etx,
            false,
            String::new(),
        );
        let (tx, rx) = mpsc::sync_channel::<UiMsg>(2);
        let live = UiLive::new(tx, Arc::default());
        let step = || "s1".to_owned();
        let count = StreamEvent::Count {
            step: step(),
            span: Some(1),
            done: 1,
            total: 2,
        };
        let drain = |app: &mut App| {
            while let Ok(m) = rx.try_recv() {
                app.handle(m, 0);
            }
        };
        // The step and the phase are open in the view; the unit open is delivered, the count
        // fills the channel, so the close finds it full.
        app.handle(
            UiMsg::Live(StreamEvent::StepBegin {
                step: step(),
                command: "t.quick".into(),
            }),
            0,
        );
        app.handle(
            UiMsg::Live(StreamEvent::Open {
                step: step(),
                id: 1,
                parent: None,
                span: SpanKind::Phase {
                    name: "p".into(),
                    unit: "things".into(),
                    total: 0,
                },
            }),
            0,
        );
        live.event(&StreamEvent::Open {
            step: step(),
            id: 10,
            parent: Some(1),
            span: SpanKind::Unit { key: "alu".into() },
        });
        live.event(&count);
        live.event(&StreamEvent::Close {
            step: step(),
            id: 10,
        });
        drain(&mut app);
        let listed = |app: &App| app.view.running().map_or(0, |r| r.units.len());
        assert_eq!(listed(&app), 1, "the close is still waiting");
        // The next event of any kind sends the waiting close first.
        live.event(&count);
        drain(&mut app);
        assert_eq!(listed(&app), 0, "a stale unit is left in the view");
    }

    #[test]
    fn a_pending_close_does_not_close_a_span_that_reuses_its_id() {
        let reg = registry(&Arc::new(AtomicBool::new(false)));
        let (etx, _erx) = mpsc::channel();
        let mut app = App::new(
            &reg,
            None,
            None,
            CancelHandle::default(),
            etx,
            false,
            String::new(),
        );
        let (tx, rx) = mpsc::sync_channel::<UiMsg>(2);
        let live = UiLive::new(tx, Arc::default());
        let step = || "s1".to_owned();
        let count = StreamEvent::Count {
            step: step(),
            span: Some(1),
            done: 1,
            total: 2,
        };
        let open = |id: u64, span: SpanKind| StreamEvent::Open {
            step: step(),
            id,
            parent: None,
            span,
        };
        app.handle(
            UiMsg::Live(StreamEvent::StepBegin {
                step: step(),
                command: "t.quick".into(),
            }),
            0,
        );
        // A unit closes while the channel is full: its close is pending.
        live.event(&open(10, SpanKind::Unit { key: "alu".into() }));
        live.event(&count);
        live.event(&StreamEvent::Close {
            step: step(),
            id: 10,
        });
        // The tracing id 10 is reused by a phase from the step thread, which may wait.
        let phase = open(
            10,
            SpanKind::Phase {
                name: "q".into(),
                unit: "things".into(),
                total: 0,
            },
        );
        std::thread::scope(|s| {
            s.spawn(|| live.event(&phase));
            // Let it find the channel full before the loop drains it.
            std::thread::sleep(std::time::Duration::from_millis(200));
            while let Ok(m) = rx.recv_timeout(std::time::Duration::from_millis(500)) {
                app.handle(m, 0);
            }
        });
        live.event(&count);
        while let Ok(m) = rx.try_recv() {
            app.handle(m, 0);
        }
        let running = app.view.running().expect("the step runs");
        let q = running
            .phases
            .iter()
            .find(|p| p.path == ["q"])
            .expect("phase q");
        assert_eq!(
            q.state,
            crate::view::PhaseState::Running,
            "the stale close ended the new phase"
        );
    }

    #[test]
    fn a_flood_of_metrics_goes_through_the_bounded_channel() {
        let release = Arc::new(AtomicBool::new(false));
        let reg = registry(&release);
        let dir = tempfile::tempdir().unwrap();
        let steps: Vec<Step> = vec![
            idle_then("t.flood"),
            when_inserted("\u{2713} s1", vec![ctrl('d')]),
        ];
        let mut surface = Script::new(&release, steps);
        let (code, _, diags) = run_app(
            request(&reg, &dir.path().join("run")),
            &mut surface,
            None,
            Ext { input: false },
            &CancelHandle::default(),
            None,
            &NoSignals,
        );
        assert_eq!(code, 0, "{diags:?}");
        assert!(surface.inserted().contains("\u{2713} s1"));
    }

    /// A writer several owners append to.
    #[derive(Clone, Default)]
    struct Shared(Arc<std::sync::Mutex<Vec<u8>>>);

    impl Write for Shared {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_panic_in_a_command_leaves_the_terminal_and_the_session_alone() {
        let release = Arc::new(AtomicBool::new(true));
        let reg = registry(&release);
        let dir = tempfile::tempdir().unwrap();
        let sink = Shared::default();
        let guard =
            crate::tui::Guard::install(Arc::new(std::sync::Mutex::new(sink.clone()))).unwrap();
        let steps: Vec<Step> = vec![
            idle_then("t.boom"),
            when_inserted("KRN0004", Vec::new()),
            idle_then("t.quick"),
            when_inserted("\u{2713} s2", vec![ctrl('d')]),
        ];
        let mut surface = Script::new(&release, steps);
        let (code, _, diags) = run_app(
            request(&reg, &dir.path().join("run")),
            &mut surface,
            None,
            Ext { input: false },
            &CancelHandle::default(),
            None,
            &guard,
        );
        assert_eq!(code, 0, "{diags:?}");
        let text = surface.inserted();
        assert!(text.contains("\u{2717} s1"), "{text}");
        // No reset bytes, no raw mode change, no screen kept for a message.
        assert!(sink.0.lock().unwrap().is_empty());
        assert!(!guard.keep_screen().load(Ordering::SeqCst));
        drop(guard);
    }

    #[test]
    fn record_is_byte_identical_with_the_ui_sink() {
        let release = Arc::new(AtomicBool::new(true));
        let reg = registry(&release);
        let dir = tempfile::tempdir().unwrap();
        let text = "[[step]]\npath = \"a\"\ncommand = \"t.flood\"\n\n\
                    [[step]]\npath = \"b\"\ncommand = \"t.quick\"\n";
        let flow = Flow::parse(text, "f.toml", &reg).unwrap();
        let ui = dir.path().join("ui");
        let mut req = request(&reg, &ui);
        flow_mut(&mut req).flow = flow.clone();
        req.interactive = false;
        let mut surface = Script::new(&release, Vec::new());
        let (code, _, diags) = run_app(
            req,
            &mut surface,
            None,
            Ext { input: false },
            &CancelHandle::default(),
            None,
            &NoSignals,
        );
        assert_eq!(code, 0, "{diags:?}");
        let plain = dir.path().join("plain");
        let mut inv = flow_of(request(&reg, &plain));
        inv.flow = flow;
        let mut io = crate::Io {
            out: Box::new(io::sink()),
            err: crate::Shared(Arc::new(std::sync::Mutex::new(Box::new(io::sink())))),
            color: false,
        };
        let only = Arc::try_unwrap(registry(&release)).ok().unwrap();
        let code = crate::run::run_plain(
            only,
            inv,
            None,
            crate::run::PrintOutput::Flag(false),
            &mut io,
        );
        assert_eq!(code, 0);
        for f in ["events.jsonl", "metrics.parquet"] {
            let a = std::fs::read(ui.join(f)).unwrap();
            let b = std::fs::read(plain.join(f)).unwrap();
            assert_ne!(a.len(), 0, "{f} is empty");
            assert!(a == b, "{f} differs");
        }
    }

    #[test]
    fn rows_taken_after_the_session_ended_reach_the_scrollback() {
        let reg = registry(&Arc::new(AtomicBool::new(false)));
        let (etx, _erx) = mpsc::channel();
        let mut app = App::new(
            &reg,
            None,
            None,
            CancelHandle::default(),
            etx,
            true,
            String::new(),
        );
        // The session sent more than one batch, its last step end and `Done`, and ended
        // before the loop took any of it: the end and `Done` come through the drain.
        let (tx, rx) = mpsc::sync_channel::<UiMsg>(UI_CHANNEL);
        let begin = StreamEvent::StepBegin {
            step: "s1".into(),
            command: "t.quick".into(),
        };
        for _ in 0..=BATCH {
            tx.send(UiMsg::Live(begin.clone())).unwrap();
        }
        tx.send(UiMsg::Record(Event {
            step: "s1".into(),
            body: sc_api::event::EventBody::StepEnd {
                status: sc_api::event::StepStatus::Ok,
                backends: std::collections::BTreeMap::new(),
            },
        }))
        .unwrap();
        tx.send(UiMsg::Done(0)).unwrap();
        app.engine_gone.store(true, Ordering::SeqCst);
        let mut surface = Script::new(&Arc::new(AtomicBool::new(true)), Vec::new());
        let ended = main_loop(&mut app, &rx, &mut surface, &NoSignals);
        assert_eq!(ended, Exit::Code(0));
        let text = surface.inserted();
        assert!(text.contains("\u{2713} s1"), "{text}");
    }

    #[test]
    fn the_end_of_the_loop_counts_the_diagnostics_not_drawn_again() {
        let reg = registry(&Arc::new(AtomicBool::new(false)));
        let (etx, _erx) = mpsc::channel();
        let mut app = App::new(
            &reg,
            None,
            None,
            CancelHandle::default(),
            etx,
            true,
            String::new(),
        );
        let (tx, rx) = mpsc::sync_channel::<UiMsg>(UI_CHANNEL);
        for (step, n) in [("s1", 1), ("s2", 2)] {
            let ev = |body| {
                UiMsg::Record(Event {
                    step: step.into(),
                    body,
                })
            };
            tx.send(ev(sc_api::event::EventBody::StepBegin {
                command: "t.quick".into(),
                pipeline: None,
            }))
            .unwrap();
            tx.send(ev(sc_api::event::EventBody::Diagnostic {
                task: None,
                seq: 0,
                diagnostic: Box::new(Diagnostic::new(
                    sc_api::diag::Code::note("TIM0207"),
                    format!("clock {n}.5 ns"),
                )),
            }))
            .unwrap();
            tx.send(ev(sc_api::event::EventBody::StepEnd {
                status: sc_api::event::StepStatus::Ok,
                backends: std::collections::BTreeMap::new(),
            }))
            .unwrap();
        }
        tx.send(UiMsg::Done(0)).unwrap();
        let mut surface = Script::new(&Arc::new(AtomicBool::new(true)), Vec::new());
        assert_eq!(
            main_loop(&mut app, &rx, &mut surface, &NoSignals),
            Exit::Code(0)
        );
        let text = surface.inserted();
        assert_eq!(text.matches("note[TIM0207]").count(), 1, "{text}");
        assert!(
            text.ends_with("1 repeated diagnostic not shown; it is in the run record"),
            "{text}"
        );
    }

    /// A sink whose events panic: a panic of the session thread outside a command.
    struct PanicSink;

    impl Sink for PanicSink {
        fn events(&mut self, _: &[Event]) -> Result<(), Diagnostic> {
            panic!("the sink broke");
        }
    }

    fn panic_sink() -> Box<dyn Sink> {
        Box::new(PanicSink)
    }

    #[test]
    fn a_panic_of_the_session_is_printed_and_fails_the_run() {
        let release = Arc::new(AtomicBool::new(true));
        let reg = registry(&release);
        let dir = tempfile::tempdir().unwrap();
        let text = "[[step]]\npath = \"a\"\ncommand = \"t.quick\"\n";
        let flow = Flow::parse(text, "f.toml", &reg).unwrap();
        for drawn in [true, false] {
            let mut req = request(&reg, &dir.path().join(format!("run-{drawn}")));
            flow_mut(&mut req).flow = flow.clone();
            req.interactive = false;
            req.test_sink = Some(panic_sink);
            let mut script = Script::new(&release, Vec::new());
            let surface: &mut dyn Surface = if drawn { &mut script } else { &mut Headless };
            let plain = (!drawn).then(|| Box::new(io::sink()) as Box<dyn Write + Send>);
            let (code, _, diags) = run_app(
                req,
                surface,
                plain,
                Ext { input: false },
                &CancelHandle::default(),
                None,
                &NoSignals,
            );
            assert_eq!(code, 101, "drawn {drawn}");
            let shown = if drawn {
                script.inserted()
            } else {
                diags
                    .iter()
                    .map(|d| [d.code().as_str(), " ", &d.message, "\n"].concat())
                    .collect()
            };
            assert!(
                shown.contains("APP0421") && shown.contains("the sink broke"),
                "drawn {drawn}: {shown}"
            );
        }
    }

    /// The request that runs `t.quick` once as a TOML flow (`script` false) or as a Tcl script.
    fn quick_request(reg: &Arc<Registry>, root: &std::path::Path, script: bool) -> Request {
        let mut req = request(reg, &root.join("run"));
        req.interactive = false;
        let flow = Front::Flow(flow_of(request(reg, &root.join("unused"))));
        let Front::Flow(mut inv) = flow else {
            unreachable!()
        };
        inv.flow = Flow::parse(
            "[[step]]\npath = \"t.quick\"\ncommand = \"t.quick\"\n",
            "f.toml",
            reg,
        )
        .unwrap();
        inv.run_dir = Some(root.join("run"));
        req.front = if script {
            let file = root.join("flow.tcl");
            std::fs::write(&file, "t.quick\n").unwrap();
            Front::Script(sc_app::script::ScriptInvocation {
                script: file,
                libraries: Vec::new(),
                opts: inv.opts,
                run_dir: inv.run_dir,
                sarif: None,
                notes: Vec::new(),
                limits: sc_app::script::ScriptLimits::default(),
            })
        } else {
            Front::Flow(inv)
        };
        req
    }

    /// The same flow as TOML and as Tcl gets the live view when drawn: the header, the live
    /// area and the finished step in the scrollback.
    #[test]
    fn a_flow_and_a_script_both_draw_the_live_view() {
        let mut seen = Vec::new();
        for script in [false, true] {
            let release = Arc::new(AtomicBool::new(true));
            let reg = registry(&release);
            let dir = tempfile::tempdir().unwrap();
            let mut surface = Script::new(&release, Vec::new());
            let (code, _, diags) = run_app(
                quick_request(&reg, dir.path(), script),
                &mut surface,
                None,
                Ext { input: false },
                &CancelHandle::default(),
                None,
                &NoSignals,
            );
            assert_eq!(code, 0, "script={script}: {diags:?}");
            let inserted = surface.inserted();
            assert!(
                inserted.contains("\u{2713} t.quick"),
                "script={script}: {inserted}"
            );
            assert!(
                inserted.contains("threads"),
                "script={script}: no header was drawn: {inserted}"
            );
            seen.push(inserted);
        }
        // The scrollback of a script has the same step line as the flow's.
        let marks = |t: &str| {
            t.lines()
                .filter(|l| l.starts_with('\u{2713}'))
                .map(|l| l.split_whitespace().take(2).collect::<Vec<_>>().join(" "))
                .collect::<Vec<_>>()
        };
        assert_eq!(marks(&seen[0]), marks(&seen[1]));
    }

    /// Without a terminal both front ends print the same plain lines and end with the same code.
    #[test]
    fn a_flow_and_a_script_print_the_same_plain_lines() {
        let mut plain = Vec::new();
        for script in [false, true] {
            let release = Arc::new(AtomicBool::new(true));
            let reg = registry(&release);
            let dir = tempfile::tempdir().unwrap();
            let buf = Shared::default();
            let (code, out, diags) = run_app(
                quick_request(&reg, dir.path(), script),
                &mut Headless,
                Some(Box::new(buf.clone())),
                Ext { input: false },
                &CancelHandle::default(),
                None,
                &NoSignals,
            );
            assert_eq!(code, 0, "script={script}: {diags:?}");
            assert!(out.is_empty(), "{out:?}");
            let text = String::from_utf8(buf.0.lock().unwrap().clone()).unwrap();
            assert!(text.contains("\u{2713} t.quick"), "script={script}: {text}");
            assert!(
                !text.contains('\u{1b}'),
                "no escapes without a terminal: {text}"
            );
            plain.push(text);
        }
        assert_eq!(plain[0], plain[1]);
    }

    /// A script that ends in an error ends the run with exit 1 through the same loop.
    #[test]
    fn a_script_error_ends_the_drawn_run_with_exit_1() {
        let release = Arc::new(AtomicBool::new(true));
        let reg = registry(&release);
        let dir = tempfile::tempdir().unwrap();
        let mut req = quick_request(&reg, dir.path(), true);
        let Front::Script(inv) = &req.front else {
            unreachable!()
        };
        std::fs::write(&inv.script, "t.quick\nerror boom\n").unwrap();
        req.interactive = false;
        let mut surface = Script::new(&release, Vec::new());
        let (code, _, _) = run_app(
            req,
            &mut surface,
            None,
            Ext { input: false },
            &CancelHandle::default(),
            None,
            &NoSignals,
        );
        assert_eq!(code, 1);
    }

    /// A script run writes the live samples of its running step to `stream.jsonl`, as a flow
    /// does, so `siliconcraft watch` shows them.
    #[test]
    fn a_script_run_writes_live_samples_to_the_stream_file() {
        for script in [false, true] {
            let release = Arc::new(AtomicBool::new(false));
            let reg = registry(&release);
            let dir = tempfile::tempdir().unwrap();
            let mut req = quick_request(&reg, dir.path(), script);
            match &mut req.front {
                Front::Script(inv) => std::fs::write(&inv.script, "t.wait\n").unwrap(),
                Front::Flow(inv) => {
                    inv.flow = Flow::parse(
                        "[[step]]\npath = \"t.wait\"\ncommand = \"t.wait\"\n",
                        "f.toml",
                        &reg,
                    )
                    .unwrap();
                }
            }
            let file = dir.path().join("run").join("stream.jsonl");
            // Hold the step for a while so the loop samples it, then let it end.
            let mut since = None;
            let steps: Vec<Step> = vec![Box::new({
                let release = Arc::clone(&release);
                move |app, _| {
                    if app.view.running().is_none() {
                        return (Vec::new(), false);
                    }
                    let t = *since.get_or_insert_with(Instant::now);
                    let over = t.elapsed() > Duration::from_millis(500);
                    if over {
                        release.store(true, Ordering::SeqCst);
                    }
                    (Vec::new(), over)
                }
            })];
            let mut surface = Script::new(&release, steps);
            let (code, _, diags) = run_app(
                req,
                &mut surface,
                None,
                Ext { input: false },
                &CancelHandle::default(),
                None,
                &NoSignals,
            );
            assert_eq!(code, 0, "script={script}: {diags:?}");
            assert!(
                surface.steps.is_empty(),
                "script={script}: the step never ran"
            );
            let text = std::fs::read_to_string(&file).unwrap();
            assert!(
                text.contains("\"kind\":\"work\""),
                "script={script}: no sample reached stream.jsonl: {text}"
            );
        }
    }
}
