//! Drawing: the live area, the status line and the history rows.
//!
//! Everything reads the terminal-free [`View`]; the time comes in as `now_ms`, so a frame
//! is a pure function of its arguments. Text is the text of [`crate::plain`].

use craft_api::diag::Severity;
use craft_api::event::StepStatus;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::runframe::{RunView, draw_frame, frame_rows_kept, look};
use super::terminal::Frame;
use crate::endview::{Role, Seg, result_segs};
use crate::plain::{SEP, clean, clock_text, duration_text, history_text, metric_text};
use crate::snippet::Snippets;
use crate::view::{HistoryItem, View};

/// Whether the screen may move.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Motion {
    /// The running phase blinks and shimmers.
    Full,
    /// A static screen.
    Reduced,
}

impl Motion {
    /// `Reduced` for the value `1` of `SC_REDUCED_MOTION`, else `Full`.
    #[must_use]
    pub fn from_env_value(value: Option<&str>) -> Motion {
        if value == Some("1") {
            Motion::Reduced
        } else {
            Motion::Full
        }
    }

    /// Reads `SC_REDUCED_MOTION`.
    #[must_use]
    pub fn from_env() -> Motion {
        Motion::from_env_value(std::env::var("SC_REDUCED_MOTION").ok().as_deref())
    }
}

pub(super) fn dim() -> Style {
    Style::default().add_modifier(Modifier::DIM)
}

pub(super) fn bold() -> Style {
    Style::default().add_modifier(Modifier::BOLD)
}

pub(super) fn fg(c: Color) -> Style {
    Style::default().fg(c)
}

/// `line` cut to `width` columns.
pub(super) fn clip_line(line: Line<'static>, width: usize) -> Line<'static> {
    let mut left = width;
    let mut spans = Vec::new();
    for span in line.spans {
        if left == 0 {
            break;
        }
        let n = span.content.chars().count();
        if n <= left {
            left -= n;
            spans.push(span);
        } else {
            let cut: String = span.content.chars().take(left).collect();
            spans.push(Span::styled(cut, span.style));
            left = 0;
        }
    }
    Line::from(spans)
}

/// The rows the live area wants now at `width` columns on a screen of `screen_rows` rows
/// (0 when no step runs): see [`super::runframe::frame_rows_kept`].
#[must_use]
pub fn live_height(v: &View, width: u16, screen_rows: u16) -> u16 {
    RunView::of(v).map_or(0, |run| frame_rows_kept(&run, width, screen_rows))
}

/// Draws the frame of the running step: see [`super::runframe::draw_frame`].
pub fn draw_live(f: &mut Frame, area: Rect, v: &View, now_ms: u64, motion: Motion) {
    let Some(run) = RunView::of(v).map(|r| r.moving(motion)) else {
        return;
    };
    draw_frame(f, area, &run, now_ms, look().marker);
}

fn count_style(n: u64, color: Color) -> Style {
    if n > 0 { fg(color) } else { dim() }
}

/// The status spans, as the mockup has them: `k/n step . elapsed . headline now -> target .` dim,
/// then `warnings` yellow and `errors` red, then the notes in yellow. `with_headline` adds the
/// headline of the open loop.
fn status_text(v: &View, now_ms: u64, with_headline: bool) -> Vec<Span<'static>> {
    let st = v.status();
    let sep = || Span::styled(" \u{b7} ", dim());
    let counts = vec![
        Span::styled(format!("\u{26a0} {}", st.warnings), fg(Color::Yellow)),
        sep(),
        Span::styled(format!("\u{2717} {}", st.errors), fg(Color::Red)),
    ];
    let mut notes = Vec::new();
    if st.skipped > 0 {
        notes.push(format!("{} lines skipped", st.skipped));
    }
    if st.bad_events > 0 {
        notes.push(format!("{} bad events", st.bad_events));
    }
    let tail = |mut spans: Vec<Span<'static>>| {
        if !notes.is_empty() {
            spans.push(sep());
            spans.push(Span::styled(notes.join(" \u{b7} "), fg(Color::Yellow)));
        }
        spans
    };
    if st.k == 0 {
        return tail(counts);
    }
    let elapsed = match v.running() {
        Some(r) if r.step == st.step => Some(now_ms.saturating_sub(r.began_ms)),
        _ => st.elapsed_ms,
    };
    let mut lead = format!("{}/{} {}", st.k, st.n, clean(&st.step));
    if let Some(e) = elapsed {
        lead.push_str(" \u{b7} ");
        lead.push_str(&clock_text(e));
    }
    if with_headline
        && let Some(h) = RunView::of(v)
            .filter(|r| r.running.step == st.step)
            .and_then(|r| r.headline())
    {
        lead.push_str(" \u{b7} ");
        lead.push_str(&h);
    }
    let mut spans = vec![Span::styled(lead, dim()), sep()];
    spans.extend(counts);
    tail(spans)
}

/// The context row under the composer. Left, in the accent colour: the run directory, the
/// step `k/n`, its name and the elapsed time. Right: the warning and error counts (coloured
/// only when above zero) and the newest values.
pub(super) fn footer_context(v: &View, now_ms: u64, run_dir: &str) -> super::footer::Context {
    let st = v.status();
    let accent = fg(Color::Cyan);
    let sep = || Span::styled(" \u{b7} ", dim());
    let mut left = Vec::new();
    if !run_dir.is_empty() {
        left.push(Span::styled(clean(run_dir), accent));
    }
    if st.k > 0 {
        if !left.is_empty() {
            left.push(sep());
        }
        left.push(Span::styled(
            format!("{}/{} {}", st.k, st.n, clean(&st.step)),
            accent.add_modifier(Modifier::BOLD),
        ));
        let elapsed = match v.running() {
            Some(r) if r.step == st.step => Some(now_ms.saturating_sub(r.began_ms)),
            _ => st.elapsed_ms,
        };
        if let Some(e) = elapsed {
            left.push(sep());
            left.push(Span::styled(clock_text(e), accent));
        }
    }
    let command = (!st.command.is_empty()).then_some(st.command.as_str());
    let mut right = Vec::new();
    if !st.values.is_empty() {
        let text: Vec<String> = st
            .values
            .iter()
            .map(|(n, x)| metric_text(n, *x, command))
            .collect();
        right.push(Span::styled(text.join(" "), dim()));
        right.push(sep());
    }
    right.push(Span::styled(
        format!("\u{26a0} {}", st.warnings),
        count_style(st.warnings, Color::Yellow),
    ));
    right.push(sep());
    right.push(Span::styled(
        format!("\u{2717} {}", st.errors),
        count_style(st.errors, Color::Red),
    ));
    super::footer::Context { left, right }
}

/// The status line text: `6/9 place.global . 0:42 . overflow 0.184 -> 0.10 . warnings . errors`.
/// The headline of the loop is left out when the line is wider than `width`.
fn status_line(v: &View, now_ms: u64, width: u16) -> Line<'static> {
    let full = Line::from(status_text(v, now_ms, true));
    if full.width() <= usize::from(width) {
        full
    } else {
        Line::from(status_text(v, now_ms, false))
    }
}

/// Draws the status line: step `k/n`, step, elapsed time, the headline of the open loop, and the
/// warning and error counts.
pub fn draw_status(f: &mut Frame, area: Rect, v: &View, now_ms: u64) {
    if area.is_empty() {
        return;
    }
    f.render_widget(Paragraph::new(status_line(v, now_ms, area.width)), area);
}

/// The styled rows of a history item for the scrollback. The text is that of
/// [`history_text`]; the time of a step and the header are added here. Wrapping at `_width`
/// is the terminal's job.
#[must_use]
#[cfg(test)]
pub fn history_lines(item: &HistoryItem, width: u16) -> Vec<Line<'static>> {
    history_lines_with(item, width, &mut Snippets::new())
}

/// The styled rows of a history item, with the snippets of `snippets`: after the first row of a
/// diagnostic come the rows of its locations, the same text as plain output (`Snippets::locations`, without
/// colour), with the control characters dropped.
#[must_use]
pub fn history_lines_with(
    item: &HistoryItem,
    _width: u16,
    snippets: &mut Snippets,
) -> Vec<Line<'static>> {
    match item {
        HistoryItem::Header {
            build,
            run_dir,
            threads,
        } => vec![Line::styled(
            format!(
                "siliconcraft {} \u{b7} {} \u{b7} {threads} threads",
                clean(build),
                clean(run_dir)
            ),
            fg(Color::Cyan).add_modifier(Modifier::BOLD),
        )],
        HistoryItem::StepResult {
            step,
            command,
            status,
            elapsed_ms,
            outcome: Some(o),
            ..
        } => vec![loop_result_line(
            &result_segs(step, command, *status, o),
            *status,
            *elapsed_ms,
        )],
        HistoryItem::StepResult {
            status, elapsed_ms, ..
        } => history_text(item, true)
            .first()
            .map(|t| result_line(t, *status, *elapsed_ms))
            .into_iter()
            .collect(),
        HistoryItem::FinalTable(_) | HistoryItem::MoreLoops(_) | HistoryItem::Repeated(_) => {
            history_text(item, true)
                .into_iter()
                .map(|t| Line::styled(t, dim()))
                .collect()
        }
        HistoryItem::Diag(d) => {
            let (sev_style, word) = match d.severity() {
                Severity::Error => (fg(Color::LightRed), "error"),
                Severity::Warning => (fg(Color::Yellow), "warning"),
                Severity::Note => (fg(Color::LightGreen), "note"),
            };
            let text = history_text(item, true).join("\n");
            let mut rows = text.split('\n');
            let first = rows.next().unwrap_or_default();
            let rest = first.strip_prefix(word).unwrap_or(first);
            let (code, msg) = rest.split_once("]: ").unwrap_or((rest, ""));
            let mut out = vec![Line::from(vec![
                Span::styled(word.to_owned(), sev_style.add_modifier(Modifier::BOLD)),
                Span::styled(format!("{code}]"), sev_style.add_modifier(Modifier::BOLD)),
                Span::styled(format!(": {msg}"), bold()),
            ])];
            out.extend(rows.map(|r| Line::raw(format!("  {r}"))));
            out.extend(super::sgr::lines(&snippets.locations(d, true)));
            out
        }
        HistoryItem::Folded { .. } => history_text(item, true)
            .into_iter()
            .map(|t| {
                let (word, rest) = t.split_at(4);
                Line::from(vec![
                    Span::styled(
                        word.to_owned(),
                        fg(Color::Cyan).add_modifier(Modifier::BOLD),
                    ),
                    Span::raw(rest.to_owned()),
                ])
            })
            .collect(),
        HistoryItem::Typed(_) => history_text(item, true)
            .into_iter()
            .map(|t| {
                let (mark, rest) = t.split_at(t.char_indices().nth(1).map_or(t.len(), |(i, _)| i));
                Line::from(vec![
                    Span::styled(mark.to_owned(), fg(Color::Cyan)),
                    Span::raw(rest.to_owned()),
                ])
            })
            .collect(),
    }
}

/// The result line of a step that ran a loop (the mockup, section 2): bold green glyph, bold
/// step, dim command and time, the figures with their tones, dim iterations and the stop reason
/// in the colour of its class. The time follows the command.
fn loop_result_line(segs: &[Seg], status: StepStatus, elapsed_ms: Option<u64>) -> Line<'static> {
    let mut spans = Vec::new();
    for s in segs {
        let style = match s.role {
            Role::Glyph => match status {
                StepStatus::Ok => fg(Color::Green),
                StepStatus::Failed => fg(Color::Red),
                StepStatus::Disabled => dim(),
            }
            .add_modifier(Modifier::BOLD),
            Role::Name => bold(),
            Role::Command | Role::Dim => dim(),
            Role::Plain => Style::default(),
            Role::Good => fg(Color::Green),
            Role::Bad => fg(Color::Red),
            Role::Warn => fg(Color::Yellow),
        };
        let mut text = s.text.clone();
        if s.role == Role::Command
            && let Some(ms) = elapsed_ms
        {
            text.push_str(" \u{b7} ");
            text.push_str(&clock_text(ms));
        }
        spans.push(Span::styled(text, style));
    }
    Line::from(spans)
}

fn result_line(text: &str, status: StepStatus, elapsed_ms: Option<u64>) -> Line<'static> {
    let (glyph, rest) = text.split_once(' ').unwrap_or((text, ""));
    let glyph_style = match status {
        StepStatus::Ok => fg(Color::Green).add_modifier(Modifier::BOLD),
        StepStatus::Failed => fg(Color::Red).add_modifier(Modifier::BOLD),
        StepStatus::Disabled => dim(),
    };
    let mut pieces = rest.split(SEP);
    let mut spans = vec![
        Span::styled(glyph.to_owned(), glyph_style.add_modifier(Modifier::BOLD)),
        Span::raw(" "),
        Span::styled(pieces.next().unwrap_or_default().to_owned(), bold()),
    ];
    if let Some(ms) = elapsed_ms {
        spans.push(Span::styled(format!("{SEP}{}", duration_text(ms)), dim()));
    }
    for p in pieces {
        let style = match p {
            "failed" => fg(Color::Red),
            "disabled" => dim(),
            _ => Style::default(),
        };
        spans.push(Span::styled(format!("{SEP}{p}"), style));
    }
    Line::from(spans)
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::manual_assert_eq,
    reason = "test code"
)]
mod tests {
    use craft_api::command::{Command, CommandKind, CommandMeta, Registry as _, Stability};
    use craft_api::diag::{API0001, API0005, Diagnostic};
    use craft_api::event::{Event, EventBody, Metric};
    use craft_kernel::Ctx;
    use sc_app::Registry;
    use sc_app::stream::{SpanKind, StreamEvent};
    use schemars::JsonSchema;
    use serde::Deserialize;

    use super::*;
    use crate::tui::test_screen::{render, snap, text};
    use crate::tui::trace_pane::TracePane;

    #[derive(Deserialize, JsonSchema)]
    struct NoParams {}

    struct Cmd;

    impl Command<Ctx> for Cmd {
        type Params = NoParams;
        type Output = ();

        fn meta(&self) -> CommandMeta {
            CommandMeta::new(
                "place.global",
                "A test command.",
                CommandKind::Mutation,
                Stability::Experimental,
                &[],
                &[],
            )
            .with_stub_help()
            .with_phases(&["init", "solve", "write"])
            .with_summary(&[
                "timing.wns.setup",
                "timing.tns.setup",
                "place.global.area_um2",
            ])
        }

        fn run(&self, _: &mut Ctx, _: NoParams) -> Result<(), Diagnostic> {
            Ok(())
        }
    }

    fn view() -> View {
        let mut reg = Registry::new();
        reg.add(Box::new(Cmd));
        View::new(&reg)
    }

    fn lbegin() -> StreamEvent {
        StreamEvent::StepBegin {
            step: "place.global".into(),
            command: "place.global".into(),
        }
    }

    /// The open or close of the top phase `name`, which counts in iterations.
    fn phase(name: &str, begin: bool) -> StreamEvent {
        let id = name
            .bytes()
            .fold(5u64, |h, b| h.wrapping_mul(131).wrapping_add(u64::from(b)));
        if begin {
            StreamEvent::Open {
                step: "place.global".into(),
                id,
                parent: None,
                span: SpanKind::Phase {
                    name: name.to_owned(),
                    unit: "iterations".into(),
                    total: 0,
                },
            }
        } else {
            StreamEvent::Close {
                step: "place.global".into(),
                id,
            }
        }
    }

    fn metric(iter: Option<u32>, name: &str, value: f64) -> StreamEvent {
        StreamEvent::Metric(Metric {
            step: "place.global".into(),
            seq: 0,
            iter,
            name: name.into(),
            value,
        })
    }

    /// The step in the first phase of `solve`, with the values of the mock-up.
    fn placing() -> View {
        let mut v = view();
        v.plan(9);
        v.live(&lbegin(), 0);
        v.live(&phase("init", true), 0);
        v.live(&phase("init", false), 400);
        v.live(&phase("solve", true), 400);
        v.live(
            &StreamEvent::Count {
                span: None,
                step: "place.global".into(),
                done: 412,
                total: 600,
            },
            450,
        );
        v.live(&metric(None, "timing.wns.setup", -13.98), 500);
        v.live(&metric(None, "timing.tns.setup", -2104.0), 500);
        v.live(&metric(None, "place.global.area_um2", 133_284.0), 500);
        v
    }

    fn looping() -> View {
        let mut v = view();
        v.live(&lbegin(), 0);
        v.live(&phase("init", true), 0);
        v.live(&phase("init", false), 400);
        v.live(&phase("solve", true), 400);
        for (i, (w, t, a)) in [
            (-20.5, -4000.0, 140_000.0),
            (-17.25, -3100.0, 137_500.0),
            (-15.0, -2500.0, 135_000.0),
            (-13.98, -2104.0, 133_284.0),
        ]
        .into_iter()
        .enumerate()
        {
            let it = Some(u32::try_from(i).unwrap());
            v.live(&metric(it, "timing.wns.setup", w), 500);
            v.live(&metric(it, "timing.tns.setup", t), 500);
            v.live(&metric(it, "place.global.area_um2", a), 500);
        }
        v
    }

    fn row_text(line: &Line) -> String {
        line.spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect()
    }

    fn warning() -> Event {
        Event {
            step: "place.global".into(),
            body: EventBody::Diagnostic {
                task: None,
                seq: 0,
                diagnostic: Box::new(Diagnostic::new(API0005, "w")),
            },
        }
    }

    fn begin_event() -> Event {
        Event {
            step: "place.global".into(),
            body: EventBody::StepBegin {
                command: "place.global".into(),
                pipeline: None,
            },
        }
    }

    fn end_event() -> Event {
        Event {
            step: "place.global".into(),
            body: EventBody::StepEnd {
                status: StepStatus::Ok,
                backends: std::collections::BTreeMap::new(),
            },
        }
    }

    #[test]
    fn status_line_full() {
        let mut v = placing();
        v.record(&warning(), 600);
        let area = Rect::new(0, 0, 110, 1);
        let buf = render(area, |f| draw_status(f, area, &v, 42_000));
        snap("status_line_full", &text(&buf));
    }

    #[test]
    fn status_line_shows_skipped_record_lines() {
        let mut v = placing();
        let area = Rect::new(0, 0, 110, 1);
        let plain = text(&render(area, |f| draw_status(f, area, &v, 42_000)));
        assert!(!plain.contains("skipped"), "{plain}");
        v.set_skipped(3);
        let shown = text(&render(area, |f| draw_status(f, area, &v, 42_000)));
        assert!(shown.contains("3 lines skipped"), "{shown}");
        let mut e = View::new(&sc_app::Registry::new());
        e.set_skipped(2);
        let shown = text(&render(area, |f| draw_status(f, area, &e, 0)));
        assert!(shown.contains("2 lines skipped"), "{shown}");
    }

    #[test]
    fn status_line_shows_bad_events_of_the_stream() {
        let mut v = placing();
        let area = Rect::new(0, 0, 110, 1);
        let plain = text(&render(area, |f| draw_status(f, area, &v, 42_000)));
        assert!(!plain.contains("bad events"), "{plain}");
        v.set_bad_events(4);
        v.set_skipped(1);
        let shown = text(&render(area, |f| draw_status(f, area, &v, 42_000)));
        assert!(shown.contains("4 bad events"), "{shown}");
        assert!(shown.contains("1 lines skipped"), "{shown}");
        let mut e = View::new(&sc_app::Registry::new());
        e.set_bad_events(2);
        let shown = text(&render(area, |f| draw_status(f, area, &e, 0)));
        assert!(shown.contains("2 bad events"), "{shown}");
    }

    #[test]
    fn status_line_without_a_time_has_no_clock() {
        let mut v = view();
        v.record_untimed(&begin_event(), 50);
        v.record_untimed(&end_event(), 60);
        let area = Rect::new(0, 0, 80, 1);
        let shown = text(&render(area, |f| draw_status(f, area, &v, 9_000)));
        assert!(
            shown.starts_with("1/1 place.global \u{b7} \u{26a0} 0"),
            "{shown}"
        );
    }

    #[test]
    fn the_status_line_has_no_summary_values() {
        let v = placing();
        for width in [40, 110] {
            let area = Rect::new(0, 0, width, 1);
            let buf = render(area, |f| draw_status(f, area, &v, 42_000));
            assert_eq!(
                text(&buf),
                "1/9 place.global \u{b7} 0:42 \u{b7} \u{26a0} 0 \u{b7} \u{2717} 0\n"
            );
        }
        let area = Rect::new(0, 0, 110, 1);
        let buf = render(area, |f| draw_status(f, area, &v, 42_000));
        assert_eq!(
            buf[(26, 0)].style().fg,
            Some(Color::Yellow),
            "the warnings are yellow even at zero"
        );
        assert_eq!(buf[(32, 0)].style().fg, Some(Color::Red));
    }

    #[test]
    fn result_line_with_summary() {
        let item = HistoryItem::StepResult {
            step: "cts.build".into(),
            command: "cts.build".into(),
            status: StepStatus::Ok,
            elapsed_ms: Some(11_700),
            summary: vec![
                ("cells".into(), 17148.0),
                ("timing.wns.setup".into(), -13.98),
            ],
            outcome: None,
        };
        let lines = history_lines(&item, 80);
        assert_eq!(lines.len(), 1);
        snap(
            "result_line_with_summary",
            &format!("{}\n", row_text(&lines[0])),
        );
        assert_eq!(lines[0].spans[0].style.fg, Some(Color::Green));
        let failed = HistoryItem::StepResult {
            step: "s".into(),
            command: "c".into(),
            status: StepStatus::Failed,
            elapsed_ms: None,
            summary: vec![],
            outcome: None,
        };
        let lines = history_lines(&failed, 80);
        assert_eq!(row_text(&lines[0]), "\u{2717} s  failed");
        assert_eq!(lines[0].spans[0].style.fg, Some(Color::Red));
    }

    #[test]
    fn a_diagnostic_with_a_span_has_its_snippet_rows() {
        use craft_api::diag::{Code, Location};
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("bad.lib");
        std::fs::write(&path, "library (x) {\n  cell (a) { area : ; }\n}\n").unwrap();
        let file = path.to_str().unwrap().to_owned();
        let diag = Diagnostic::new(Code::error("LIB0001"), "bad").at(Location::Span {
            file: file.clone(),
            start: 16,
            end: 20,
        });
        let lines = history_lines(&HistoryItem::Diag(Box::new(diag)), 80);
        let rows: Vec<String> = lines.iter().map(row_text).collect();
        assert!(rows[0].starts_with("error[LIB0001]: bad"), "{rows:?}");
        assert!(
            rows.iter().any(|r| r.contains(&format!("{file}:2:3"))),
            "{rows:?}"
        );
        assert!(
            rows.iter().any(|r| r.contains("cell (a) { area : ; }")),
            "{rows:?}"
        );
        assert!(!rows.iter().any(|r| r.contains("bytes")), "{rows:?}");
    }

    #[test]
    fn snippet_rows_carry_the_styles_of_annotate_snippets() {
        use craft_api::diag::{Code, Location};
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("bad.lib");
        std::fs::write(&path, "library (x) {\n  cell (a) { area : ; }\n}\n").unwrap();
        let diag = Diagnostic::new(Code::error("LIB0001"), "bad").at(Location::Span {
            file: path.to_str().unwrap().to_owned(),
            start: 16,
            end: 20,
        });
        let lines = history_lines(&HistoryItem::Diag(Box::new(diag)), 80);
        // the header: the severity word and the code in the colour, the message bold
        assert_eq!(lines[0].spans[0].style.fg, Some(Color::LightRed));
        assert!(
            lines[0].spans[2]
                .style
                .add_modifier
                .contains(Modifier::BOLD)
        );
        let span_with = |text: &str| {
            lines
                .iter()
                .flat_map(|l| l.spans.iter())
                .find(|s| s.content.contains(text))
                .unwrap_or_else(|| panic!("no span with {text}"))
        };
        let arrow = span_with("-->");
        assert_eq!(arrow.style.fg, Some(Color::LightBlue));
        assert!(arrow.style.add_modifier.contains(Modifier::BOLD));
        let gutter = lines
            .iter()
            .flat_map(|l| l.spans.iter())
            .find(|s| s.content == "2")
            .expect("the line number");
        assert_eq!(gutter.style.fg, Some(Color::LightBlue));
        let carets = span_with("^^^^");
        assert_eq!(carets.style.fg, Some(Color::LightRed));
        assert_eq!(carets.content, "^^^^");
        // no escape byte reaches the screen rows
        let rows: Vec<String> = lines.iter().map(row_text).collect();
        assert!(!rows.iter().any(|r| r.contains('\x1b')), "{rows:?}");
    }

    #[cfg(feature = "highlight")]
    #[test]
    fn the_source_row_of_an_rtl_snippet_has_syntax_styles() {
        use craft_api::diag::{Code, Location};
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("g.sv");
        std::fs::write(&path, "module g;\n  assign w = 8'hFF;\nendmodule\n").unwrap();
        let diag = Diagnostic::new(Code::warning("RTL0402"), "w").at(Location::Span {
            file: path.to_str().unwrap().to_owned(),
            start: 12,
            end: 18,
        });
        let lines = history_lines(&HistoryItem::Diag(Box::new(diag)), 80);
        let span = |text: &str| {
            lines
                .iter()
                .flat_map(|l| l.spans.iter())
                .find(|s| s.content == text)
                .unwrap_or_else(|| panic!("no span {text}"))
        };
        let keyword = span("assign");
        assert_eq!(keyword.style.fg, Some(Color::Magenta));
        assert!(keyword.style.add_modifier.contains(Modifier::BOLD));
        assert_eq!(span("8'hFF").style.fg, Some(Color::Cyan));
        let rows: Vec<String> = lines.iter().map(row_text).collect();
        assert!(
            rows.iter().any(|r| r.contains("2 |   assign w = 8'hFF;")),
            "{rows:?}"
        );
    }

    #[test]
    fn diagnostic_and_header_rows() {
        let diag = Diagnostic::new(API0001, "first\nsecond");
        let lines = history_lines(&HistoryItem::Diag(Box::new(diag)), 80);
        let rows: Vec<String> = lines.iter().map(row_text).collect();
        assert_eq!(rows[1], "  second");
        assert!(rows[0].starts_with("error[API0001]: first"), "{rows:?}");
        let header = history_lines(
            &HistoryItem::Header {
                build: "b1".into(),
                run_dir: "/r".into(),
                threads: 4,
            },
            80,
        );
        assert_eq!(
            row_text(&header[0]),
            "siliconcraft b1 \u{b7} /r \u{b7} 4 threads"
        );
        let typed = history_lines(&HistoryItem::Typed("db.stats".into()), 80);
        assert_eq!(row_text(&typed[0]), "\u{203a} db.stats");
    }

    #[test]
    fn trace_pane_newest_lines() {
        use std::io::Write as _;
        let pane = TracePane::new();
        let mut w = pane.sink();
        for i in 1..=5 {
            writeln!(w, "line {i}").unwrap();
        }
        write!(w, "partial").unwrap();
        let area = Rect::new(0, 0, 8, 3);
        let buf = render(area, |f| pane.draw(f, area));
        snap("trace_pane_newest_lines", &text(&buf));
        assert_eq!(pane.lines().len(), 5, "an unfinished line is not a line");
    }

    #[test]
    fn trace_pane_keeps_200_lines_without_control_characters() {
        use std::io::Write as _;
        let pane = TracePane::new();
        let mut w = pane.sink();
        for i in 0..250 {
            writeln!(w, "\x1b[31mn{i}\x1b[0m").unwrap();
        }
        let lines = pane.lines();
        assert_eq!(lines.len(), 200);
        assert_eq!(lines[0], "[31mn50[0m");
        assert_eq!(lines[199], "[31mn249[0m");
    }

    #[test]
    fn tiny_terminal_does_not_panic() {
        for v in [placing(), looping(), view()] {
            for (w, h) in [(20, 5), (1, 1), (3, 2), (300, 2), (20, 0)] {
                let area = Rect::new(0, 0, w, h);
                let _ = render(area, |f| {
                    draw_live(f, area, &v, 42_000, Motion::Full);
                    draw_status(f, area, &v, 42_000);
                    TracePane::new().draw(f, area);
                });
            }
        }
        // The running phase stays in view when the area is short.
        let v = placing();
        let area = Rect::new(0, 0, 20, 2);
        let buf = render(area, |f| draw_live(f, area, &v, 42_000, Motion::Reduced));
        assert!(text(&buf).contains("solve"), "{}", text(&buf));
    }

    #[test]
    fn the_bar_shows_done_total_and_its_unit() {
        let v = placing();
        let area = Rect::new(0, 0, 112, 12);
        let t = text(&render(area, |f| {
            draw_live(f, area, &v, 42_000, Motion::Reduced);
        }));
        assert!(t.contains("412 / 600 iterations"), "{t}");
        assert!(t.contains('\u{2501}'), "the bar is drawn\n{t}");
    }

    #[test]
    fn no_unit_no_bar() {
        // The same step with no named progress: the dot and the elapsed time only.
        let mut v = view();
        v.plan(9);
        v.live(&lbegin(), 0);
        v.live(&phase("solve", true), 400);
        assert!(v.running().unwrap().progress.is_none());
        let area = Rect::new(0, 0, 112, 12);
        let t = text(&render(area, |f| {
            draw_live(f, area, &v, 42_000, Motion::Reduced);
        }));
        assert!(!t.contains('\u{2501}'), "{t}");
        assert!(!t.contains(" / "), "{t}");
    }

    #[test]
    fn live_height_follows_the_step() {
        assert_eq!(live_height(&view(), 112, 60), 0);
        assert_eq!(
            live_height(&placing(), 112, 60),
            8,
            "three phases: the least frame"
        );
        assert_eq!(
            live_height(&placing(), 112, 18),
            8,
            "8 wins on a small screen"
        );
    }

    #[test]
    fn the_step_is_drawn_in_a_rounded_box() {
        let mut v = placing();
        v.header("b", "run", 16);
        let area = Rect::new(0, 0, 60, 8);
        let buf = render(area, |f| draw_live(f, area, &v, 42_000, Motion::Reduced));
        let shown = text(&buf);
        let rows: Vec<&str> = shown.lines().collect();
        assert!(
            rows[0].starts_with("\u{256d}\u{2500} place.global 0:42 \u{b7} 16 threads "),
            "{shown}"
        );
        assert!(rows[0].ends_with('\u{256e}'), "{shown}");
        assert_eq!(rows[0].chars().count(), 60);
        assert!(
            rows[7].starts_with('\u{2570}') && rows[7].ends_with('\u{256f}'),
            "{shown}"
        );
        for row in &rows[1..7] {
            assert!(row.starts_with('\u{2502}'), "{shown}");
            assert!(row.ends_with('\u{2502}'), "{shown}");
            assert_eq!(row.chars().count(), 60, "{shown}");
        }
        assert_eq!(
            buf[(0, 0)].style().add_modifier,
            Modifier::DIM,
            "dim border"
        );
    }

    #[test]
    fn hidden_characters_never_reach_the_screen() {
        let mut v = view();
        let evil = "st\u{202e}ep\x1b[31m\u{2066}";
        v.live(
            &StreamEvent::StepBegin {
                step: evil.into(),
                command: "place.global".into(),
            },
            0,
        );
        v.live(
            &StreamEvent::Open {
                step: evil.into(),
                id: 1,
                parent: None,
                span: SpanKind::Phase {
                    name: "so\u{202d}lve\x07".to_owned(),
                    unit: String::new(),
                    total: 0,
                },
            },
            0,
        );
        for (w, h) in [(60, 8), (60, 2)] {
            let area = Rect::new(0, 0, w, h);
            let buf = render(area, |f| draw_live(f, area, &v, 1_000, Motion::Reduced));
            let shown = text(&buf);
            for c in shown.chars().filter(|c| *c != '\n') {
                assert!(!crate::plain::is_hidden(c), "{c:?} in\n{shown}");
            }
            assert!(shown.contains("step[31m"), "{shown}");
            assert!(shown.contains("solve"), "{shown}");
        }
    }

    // ---- the end of a loop ------------------------------------------------------------

    use crate::endview::End;
    use crate::endview::fixtures::{STOPS, outcome};
    use crate::loopview::StopReason;

    fn loop_item(end: End, status: StepStatus, elapsed_ms: Option<u64>) -> HistoryItem {
        let o = outcome(end);
        HistoryItem::StepResult {
            step: "repair".into(),
            command: "opt.timing_repair".into(),
            status,
            elapsed_ms,
            summary: vec![("cells".into(), 1.0)],
            outcome: Some(Box::new(o)),
        }
    }

    fn style_of<'a>(line: &'a Line, text: &str) -> &'a Style {
        &line
            .spans
            .iter()
            .find(|s| s.content == text)
            .unwrap_or_else(|| panic!("no span {text:?} in {}", row_text(line)))
            .style
    }

    #[test]
    fn the_live_result_line_adds_the_time_after_the_command() {
        let item = loop_item(
            End::Stop(StopReason::Known(&STOPS[0])),
            StepStatus::Ok,
            Some(161_000),
        );
        let lines = history_lines(&item, 80);
        assert_eq!(lines.len(), 1);
        assert_eq!(
            row_text(&lines[0]),
            "\u{2713} repair  opt.timing_repair \u{b7} 2:41   WNS \u{2212}0.214 \u{2192} \u{2212}0.036 ns   TNS \u{2212}38.20 \u{2192} \u{2212}0.94 ns   violators 1 204 \u{2192} 49   area +0.34 %   18 iterations \u{b7} stopped: no accepted move in 3 iterations"
        );
        let no_time = history_lines(&loop_item(End::Open, StepStatus::Ok, None), 80);
        assert!(
            row_text(&no_time[0]).starts_with("\u{2713} repair  opt.timing_repair   WNS"),
            "{}",
            row_text(&no_time[0])
        );
    }

    #[test]
    fn the_result_line_follows_the_mockup_styles() {
        let item = loop_item(
            End::Stop(StopReason::Known(&STOPS[0])),
            StepStatus::Ok,
            Some(161_000),
        );
        let l = &history_lines(&item, 80)[0];
        let glyph = style_of(l, "\u{2713}");
        assert_eq!(glyph.fg, Some(Color::Green));
        assert!(glyph.add_modifier.contains(Modifier::BOLD));
        let name = style_of(l, "repair");
        assert!(name.add_modifier.contains(Modifier::BOLD));
        assert_eq!(name.fg, None);
        let cmd = style_of(l, "opt.timing_repair \u{b7} 2:41");
        assert!(cmd.add_modifier.contains(Modifier::DIM));
        assert_eq!(
            style_of(l, "\u{2212}0.214").fg,
            Some(Color::Red),
            "bad value"
        );
        assert_eq!(style_of(l, "\u{2212}0.036").fg, Some(Color::Red));
        assert_eq!(style_of(l, "1 204").fg, None, "no bound");
        assert!(style_of(l, "+0.34 %").add_modifier.contains(Modifier::DIM));
        assert!(
            style_of(l, "18 iterations \u{b7}")
                .add_modifier
                .contains(Modifier::DIM)
        );
        let stop = style_of(l, "stopped: no accepted move in 3 iterations");
        assert_eq!(stop.fg, Some(Color::Yellow), "gave up");
        for (i, color) in [(1, Color::Green), (2, Color::Red)] {
            let l = &history_lines(
                &loop_item(
                    End::Stop(StopReason::Known(&STOPS[i])),
                    StepStatus::Ok,
                    None,
                ),
                80,
            )[0];
            let text = format!("stopped: {}", STOPS[i].text);
            assert_eq!(style_of(l, &text).fg, Some(color), "{text}");
        }
    }

    #[test]
    fn the_final_table_is_dim_and_equals_plain_text() {
        let item = HistoryItem::FinalTable(Box::new(outcome(End::Open)));
        let lines = history_lines(&item, 80);
        let plain = history_text(&item, false);
        // The header, four rows and the note.
        assert_eq!(lines.len(), 6);
        for (l, p) in lines.iter().zip(&plain) {
            assert_eq!(&row_text(l), p);
            assert!(l.style.add_modifier.contains(Modifier::DIM), "{p}");
        }
        assert!(plain[0].starts_with("    iter"));
    }

    /// The block a step leaves in the scrollback when it ends, as a terminal of `width` columns
    /// shows it: the result line, the final table and the note.
    fn finished_block(width: u16) -> String {
        use crate::endview::fixtures::{REPAIR, values_at};
        use crate::tui::terminal::InlineTerminal;
        use crate::tui::test_screen::Screen;
        use ratatui::layout::Size;

        let mut v = View::new(&Registry::new()).with_kinds(&[&REPAIR]);
        let at = |body| Event {
            step: "repair".into(),
            body,
        };
        v.record(
            &at(EventBody::StepBegin {
                command: "opt.timing_repair".into(),
                pipeline: None,
            }),
            0,
        );
        for iter in 1..=18 {
            v.record(
                &at(EventBody::Row {
                    kind: "repair".into(),
                    iter,
                    limit: None,
                    target: None,
                    values: values_at(iter),
                    depth: 0,
                }),
                0,
            );
        }
        v.record(
            &at(EventBody::Stop {
                kind: "repair".into(),
                code: "fix_rate".into(),
                depth: 0,
            }),
            0,
        );
        v.record(
            &at(EventBody::StepEnd {
                status: StepStatus::Ok,
                backends: std::collections::BTreeMap::new(),
            }),
            161_000,
        );
        let lines: Vec<Line<'static>> = v
            .take_history()
            .iter()
            .flat_map(|item| history_lines(item, width))
            .collect();
        let mut t = InlineTerminal::new(Vec::new(), Size { width, height: 40 }, 38);
        t.set_viewport_height(2);
        t.draw(|_| {}).unwrap();
        t.insert_history(&lines).unwrap();
        let mut screen = Screen::new(usize::from(width), 40);
        screen.set_cursor(38, 0);
        screen.feed(t.writer());
        let mut rows: Vec<String> = screen.scrollback().to_vec();
        rows.extend(screen.rows());
        let blank = |r: &String| r.trim().is_empty();
        while rows.last().is_some_and(blank) {
            rows.pop();
        }
        while rows.first().is_some_and(blank) {
            rows.remove(0);
        }
        format!("{}\n", rows.join("\n"))
    }

    #[test]
    fn finished_block_150_cols() {
        let block = finished_block(150);
        assert!(
            block.contains("resize 301 \u{b7} buffer 104 \u{b7} swap 7"),
            "{block}"
        );
        snap("finished_block_150_cols", &block);
    }

    #[test]
    fn finished_block_90_cols() {
        let block = finished_block(90);
        // The table is wider than the terminal; the terminal wraps its lines.
        assert!(block.contains("moves"), "{block}");
        snap("finished_block_90_cols", &block);
    }
}
