//! Drawing: the live area, the status line and the history rows.
//!
//! Everything reads the terminal-free [`View`]; the time comes in as `now_ms`, so a frame
//! is a pure function of its arguments. Text is the text of [`crate::plain`].

use std::fmt::Write as _;

use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use sc_api::diag::Severity;
use sc_api::event::StepStatus;

use super::shimmer::{animated_dot, shimmer_spans, static_dot, truecolor_from};
use super::terminal::Frame;
use crate::plain::{
    SEP, clock_text, duration_text, fmt_value, history_text, metric_label, metric_text,
};
use crate::view::{HistoryItem, IterRow, PhaseRow, PhaseState, RunningStep, View};

/// The widest the bar is drawn, in columns.
const BAR_WIDTH: usize = 20;
/// The most rows of the live area.
pub const MAX_LIVE_ROWS: u16 = 24;
/// The most metric columns of the iteration table.
const MAX_COLUMNS: usize = 4;
const SPARK: [char; 8] = [
    '\u{2581}', '\u{2582}', '\u{2583}', '\u{2584}', '\u{2585}', '\u{2586}', '\u{2587}', '\u{2588}',
];

/// Whether the screen may move.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Motion {
    /// Animated dot and shimmer.
    Full,
    /// A static dot, no shimmer.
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

fn truecolor() -> bool {
    truecolor_from(std::env::var("COLORTERM").ok().as_deref())
}

fn dim() -> Style {
    Style::default().add_modifier(Modifier::DIM)
}

fn bold() -> Style {
    Style::default().add_modifier(Modifier::BOLD)
}

fn fg(c: Color) -> Style {
    Style::default().fg(c)
}

fn dot(now_ms: u64, motion: Motion) -> Span<'static> {
    match motion {
        Motion::Full => animated_dot(now_ms, truecolor()),
        Motion::Reduced => static_dot(),
    }
}

/// The bar of `done` out of `total` in `width` columns. An unknown total (0) is an empty
/// bar.
fn bar(done: u64, total: u64, width: usize) -> String {
    let filled = if total == 0 {
        0
    } else {
        let w = u128::from(done.min(total)) * width as u128 / u128::from(total);
        usize::try_from(w).unwrap_or(width)
    };
    let mut s = "\u{2588}".repeat(filled);
    s.push_str(&"\u{2591}".repeat(width - filled));
    s
}

fn sparkline(values: &[f64]) -> String {
    let (lo, hi) = values
        .iter()
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(l, h), v| {
            (l.min(*v), h.max(*v))
        });
    values
        .iter()
        .map(|v| {
            if hi.partial_cmp(&lo) != Some(std::cmp::Ordering::Greater) || !v.is_finite() {
                return SPARK[3];
            }
            let t = ((v - lo) / (hi - lo) * 7.0).round().clamp(0.0, 7.0);
            // `t` is an integer in 0..=7 after rounding and clamping.
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            SPARK[t as usize]
        })
        .collect()
}

fn head_line(r: &RunningStep, now_ms: u64) -> Vec<Span<'static>> {
    let mut spans = vec![Span::styled(r.step.clone(), bold())];
    if r.command != r.step {
        spans.push(Span::styled(format!("{SEP}{}", r.command), dim()));
    }
    spans.push(Span::styled(
        format!("{SEP}{}", clock_text(now_ms.saturating_sub(r.began_ms))),
        dim(),
    ));
    spans
}

/// A work count as a float; counts past 2^52 lose their last digits, which a bar text does not show.
#[allow(clippy::cast_precision_loss)]
fn units(n: u64) -> f64 {
    n as f64
}

fn progress_spans(r: &RunningStep) -> Vec<Span<'static>> {
    let Some(p) = r.progress else {
        return Vec::new();
    };
    let mut text = format!("{SEP}{}", bar(p.done, p.total, BAR_WIDTH));
    text.push(' ');
    text.push_str(&fmt_value(units(p.done)));
    if p.total > 0 {
        text.push_str(" / ");
        text.push_str(&fmt_value(units(p.total)));
    }
    vec![Span::raw(text)]
}

fn values_span(v: &View, r: &RunningStep) -> Option<Span<'static>> {
    let st = v.status();
    if st.step != r.step || st.values.is_empty() {
        return None;
    }
    let text: Vec<String> = st.values.iter().map(|(n, x)| metric_text(n, *x)).collect();
    Some(Span::raw(format!("{SEP}{}", text.join(SEP))))
}

fn phase_line(
    row: &PhaseRow,
    running: bool,
    r: &RunningStep,
    v: &View,
    now_ms: u64,
    motion: Motion,
) -> Line<'static> {
    let indent = " ".repeat(2 * row.path.len());
    let name = row.path.last().cloned().unwrap_or_default();
    let mut spans = vec![Span::raw(indent)];
    match row.state {
        PhaseState::Done => {
            spans.push(Span::styled("\u{2713} ", fg(Color::Green)));
            spans.push(Span::raw(name));
            if let Some(ms) = row.elapsed_ms {
                spans.push(Span::styled(format!("{SEP}{}", duration_text(ms)), dim()));
            }
        }
        PhaseState::Pending => {
            spans.push(Span::styled("\u{b7} ", dim()));
            spans.push(Span::styled(name, dim()));
        }
        PhaseState::Running => {
            spans.push(dot(now_ms, motion));
            spans.push(Span::raw(" "));
            match motion {
                Motion::Full => spans.extend(shimmer_spans(&name, now_ms, truecolor())),
                Motion::Reduced => spans.push(Span::styled(name, bold())),
            }
            if let Some(b) = row.began_ms {
                spans.push(Span::styled(
                    format!("{SEP}{}", duration_text(now_ms.saturating_sub(b))),
                    dim(),
                ));
            }
            if running {
                spans.extend(progress_spans(r));
                spans.extend(values_span(v, r));
            }
        }
    }
    Line::from(spans)
}

fn iteration_lines(rows: &[IterRow]) -> Vec<Line<'static>> {
    if rows.is_empty() {
        return Vec::new();
    }
    let mut names: Vec<&str> = Vec::new();
    for row in rows {
        for (n, _) in &row.values {
            if names.len() < MAX_COLUMNS && !names.contains(&n.as_str()) {
                names.push(n);
            }
        }
    }
    let cell = |row: &IterRow, n: &str| {
        row.values
            .iter()
            .find(|(m, _)| m == n)
            .map_or_else(|| "-".to_owned(), |(_, x)| fmt_value(*x))
    };
    let widths: Vec<usize> = names
        .iter()
        .map(|n| {
            rows.iter()
                .map(|r| cell(r, n).chars().count())
                .chain([metric_label(n).chars().count()])
                .max()
                .unwrap_or(0)
        })
        .collect();
    let mut out = Vec::new();
    let mut head = format!("  {:>4}", "iter");
    for (n, w) in names.iter().zip(&widths) {
        let _ = write!(head, "  {:>w$}", metric_label(n));
    }
    out.push(Line::styled(head, dim()));
    for row in rows {
        let mut text = format!("  {:>4}", row.iter);
        for (n, w) in names.iter().zip(&widths) {
            let _ = write!(text, "  {:>w$}", cell(row, n));
        }
        out.push(Line::raw(text));
    }
    if rows.len() >= 2
        && let Some(first) = names.first()
    {
        let series: Vec<f64> = rows
            .iter()
            .filter_map(|r| r.values.iter().find(|(m, _)| m == first).map(|(_, x)| *x))
            .collect();
        if series.len() >= 2 {
            out.push(Line::from(vec![
                Span::styled(format!("  {} ", metric_label(first)), dim()),
                Span::raw(sparkline(&series)),
            ]));
        }
    }
    out
}

/// The rows of the live area for at most `height` rows.
fn live_lines(v: &View, now_ms: u64, motion: Motion, height: usize) -> Vec<Line<'static>> {
    let Some(r) = v.running() else {
        return Vec::new();
    };
    if height == 0 {
        return Vec::new();
    }
    let mut head = Vec::new();
    if r.phases.is_empty() {
        head.push(dot(now_ms, motion));
        head.push(Span::raw(" "));
    }
    head.extend(head_line(r, now_ms));
    if r.phases.is_empty() {
        head.extend(progress_spans(r));
        head.extend(values_span(v, r));
    }
    let mut out = vec![Line::from(head)];
    let rest = height - 1;
    let iters = iteration_lines(&r.iterations.iter().cloned().collect::<Vec<_>>());
    let n = r.phases.len();
    let phase_rows = n.min(rest.max(rest.saturating_sub(iters.len())).max(rest / 2));
    let at = r
        .phases
        .iter()
        .position(|p| p.state == PhaseState::Running)
        .unwrap_or(0);
    let start = (at + 1).saturating_sub(phase_rows);
    let last_running = r
        .phases
        .iter()
        .rposition(|p| p.state == PhaseState::Running);
    for (i, row) in r.phases.iter().enumerate().skip(start).take(phase_rows) {
        out.push(phase_line(
            row,
            Some(i) == last_running,
            r,
            v,
            now_ms,
            motion,
        ));
    }
    let left = rest - phase_rows;
    if left > 0 && !iters.is_empty() {
        if iters.len() <= left {
            out.extend(iters);
        } else {
            // The header, then the newest rows.
            let mut it = iters.into_iter();
            out.extend(it.next());
            let body: Vec<_> = it.collect();
            let take = left - 1;
            out.extend(body[body.len().saturating_sub(take)..].iter().cloned());
        }
    }
    out
}

/// The rows the live area wants now (0 when no step runs).
#[must_use]
pub fn live_height(v: &View) -> u16 {
    let n = live_lines(v, 0, Motion::Reduced, usize::from(MAX_LIVE_ROWS)).len();
    u16::try_from(n).unwrap_or(MAX_LIVE_ROWS)
}

/// Draws the running step: its phases, bar, newest values, iteration rows and sparkline.
/// What does not fit is left out (a phase window around the running phase; the newest
/// iteration rows); each row is cut at the right edge.
pub fn draw_live(f: &mut Frame, area: Rect, v: &View, now_ms: u64, motion: Motion) {
    if area.is_empty() {
        return;
    }
    let lines = live_lines(v, now_ms, motion, usize::from(area.height));
    f.render_widget(Paragraph::new(lines), area);
}

fn count_style(n: u64, color: Color) -> Style {
    if n > 0 { fg(color) } else { dim() }
}

fn status_text(v: &View, now_ms: u64, with_values: bool) -> Vec<Span<'static>> {
    let st = v.status();
    let counts = vec![
        Span::styled(
            format!("\u{26a0} {}", st.warnings),
            count_style(st.warnings, Color::Yellow),
        ),
        Span::raw(" "),
        Span::styled(
            format!("\u{2717} {}", st.errors),
            count_style(st.errors, Color::Red),
        ),
    ];
    if st.k == 0 {
        return counts;
    }
    let elapsed = match v.running() {
        Some(r) if r.step == st.step => now_ms.saturating_sub(r.began_ms),
        _ => st.elapsed_ms,
    };
    let sep = || Span::styled(" \u{b7} ", dim());
    let mut spans = vec![
        Span::raw(format!("{}/{} ", st.k, st.n)),
        Span::styled(st.step.clone(), bold()),
        sep(),
        Span::raw(clock_text(elapsed)),
    ];
    if with_values && !st.values.is_empty() {
        let text: Vec<String> = st.values.iter().map(|(n, x)| metric_text(n, *x)).collect();
        spans.push(sep());
        spans.push(Span::raw(text.join(" ")));
    }
    spans.push(sep());
    spans.extend(counts);
    spans
}

/// The status line text: `6/9 place.global . 0:42 . WNS ... . warnings errors`. The values
/// are left out first when the line is wider than `width`.
fn status_line(v: &View, now_ms: u64, width: u16) -> Line<'static> {
    let full = Line::from(status_text(v, now_ms, true));
    if full.width() <= usize::from(width) {
        full
    } else {
        Line::from(status_text(v, now_ms, false))
    }
}

/// Draws the status line: step `k/n`, step, elapsed time, the newest summary values, and the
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
pub fn history_lines(item: &HistoryItem, _width: u16) -> Vec<Line<'static>> {
    match item {
        HistoryItem::Header {
            build,
            run_dir,
            threads,
        } => vec![Line::styled(
            format!("sc {build} \u{b7} {run_dir} \u{b7} {threads} threads"),
            bold(),
        )],
        HistoryItem::StepResult {
            status, elapsed_ms, ..
        } => history_text(item, true)
            .first()
            .map(|t| result_line(t, *status, *elapsed_ms))
            .into_iter()
            .collect(),
        HistoryItem::Diag(d) => {
            let (sev_style, word) = match d.severity() {
                Severity::Error => (fg(Color::Red), "error"),
                Severity::Warning => (fg(Color::Yellow), "warning"),
                Severity::Note => (fg(Color::Cyan), "note"),
            };
            let text = history_text(item, true).join("\n");
            let mut rows = text.split('\n');
            let first = rows.next().unwrap_or_default();
            let rest = first.strip_prefix(word).unwrap_or(first);
            let (code, msg) = rest.split_once("]: ").unwrap_or((rest, ""));
            let mut out = vec![Line::from(vec![
                Span::styled(word.to_owned(), sev_style.add_modifier(Modifier::BOLD)),
                Span::styled(format!("{code}]"), bold()),
                Span::raw(format!(": {msg}")),
            ])];
            out.extend(rows.map(|r| Line::raw(format!("  {r}"))));
            out
        }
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

fn result_line(text: &str, status: StepStatus, elapsed_ms: Option<u64>) -> Line<'static> {
    let (glyph, rest) = text.split_once(' ').unwrap_or((text, ""));
    let glyph_style = match status {
        StepStatus::Ok => fg(Color::Green),
        StepStatus::Failed => fg(Color::Red),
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
    use std::path::PathBuf;

    use ratatui::buffer::Buffer;
    use sc_api::command::{Command, CommandKind, CommandMeta, Registry as _, Stability};
    use sc_api::diag::{API0001, API0005, Diagnostic};
    use sc_api::event::{Event, EventBody, Metric};
    use sc_api::live::LiveEvent;
    use sc_app::Registry;
    use sc_kernel::Ctx;
    use sc_kernel::job::Progress;
    use schemars::JsonSchema;
    use serde::Deserialize;

    use super::*;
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
            .with_summary(&["wns", "tns", "area"])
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

    fn lbegin() -> LiveEvent {
        LiveEvent::StepBegin {
            step: "place.global".into(),
            command: "place.global".into(),
        }
    }

    fn phase(name: &str, begin: bool) -> LiveEvent {
        LiveEvent::Phase {
            step: "place.global".into(),
            path: vec![name.to_owned()],
            begin,
        }
    }

    fn metric(iter: Option<u32>, name: &str, value: f64) -> LiveEvent {
        LiveEvent::Metric(Metric {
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
        v.work(
            "place.global",
            Progress {
                done: 412,
                total: 600,
            },
        );
        v.live(&metric(None, "wns", -13.98), 500);
        v.live(&metric(None, "tns", -2104.0), 500);
        v.live(&metric(None, "area", 133_284.0), 500);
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
            v.live(&metric(it, "wns", w), 500);
            v.live(&metric(it, "tns", t), 500);
            v.live(&metric(it, "area", a), 500);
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

    fn render(area: Rect, draw: impl FnOnce(&mut Frame)) -> Buffer {
        let mut buf = Buffer::empty(area);
        draw(&mut Frame::new(area, &mut buf));
        buf
    }

    fn text(buf: &Buffer) -> String {
        let a = buf.area;
        (0..a.height)
            .map(|y| {
                let row: String = (0..a.width)
                    .map(|x| buf[(a.x + x, a.y + y)].symbol().to_owned())
                    .collect();
                row.trim_end().to_owned()
            })
            .collect::<Vec<_>>()
            .join("\n")
            + "\n"
    }

    /// Compares `got` with `snapshots/NAME.txt`. `SC_BLESS=1` writes the file.
    fn snap(name: &str, got: &str) {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("src/tui/snapshots")
            .join(format!("{name}.txt"));
        if std::env::var("SC_BLESS").is_ok_and(|v| v == "1") {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, got).unwrap();
        }
        let want = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("no snapshot {}: {e}", path.display()));
        assert_eq!(got, want, "snapshot {name}");
    }

    #[test]
    fn live_place_global() {
        let v = placing();
        let area = Rect::new(0, 0, 100, 5);
        let buf = render(area, |f| draw_live(f, area, &v, 42_000, Motion::Reduced));
        snap("live_place_global", &text(&buf));
    }

    #[test]
    fn live_loop_iterations() {
        let v = looping();
        let area = Rect::new(0, 0, 60, 12);
        let buf = render(area, |f| draw_live(f, area, &v, 9_000, Motion::Reduced));
        snap("live_loop_iterations", &text(&buf));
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
    fn status_line_drops_values_when_narrow() {
        let v = placing();
        let area = Rect::new(0, 0, 40, 1);
        let buf = render(area, |f| draw_status(f, area, &v, 42_000));
        assert_eq!(
            text(&buf),
            "1/9 place.global \u{b7} 0:42 \u{b7} \u{26a0} 0 \u{2717} 0\n"
        );
    }

    #[test]
    fn result_line_with_summary() {
        let item = HistoryItem::StepResult {
            step: "synth.map".into(),
            command: "synth.map".into(),
            status: StepStatus::Ok,
            elapsed_ms: Some(11_700),
            summary: vec![("cells".into(), 17148.0), ("wns".into(), -13.98)],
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
        };
        let lines = history_lines(&failed, 80);
        assert_eq!(row_text(&lines[0]), "\u{2717} s  failed");
        assert_eq!(lines[0].spans[0].style.fg, Some(Color::Red));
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
        assert_eq!(row_text(&header[0]), "sc b1 \u{b7} /r \u{b7} 4 threads");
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
    fn reduced_motion_draws_a_static_dot() {
        let v = placing();
        let area = Rect::new(0, 0, 100, 5);
        let at = |t| render(area, |f| draw_live(f, area, &v, t, Motion::Reduced));
        // The blink phase and the shimmer position differ between these times; the dot
        // (row 2, column 2) does not.
        let dot_of = |b: &Buffer| (b[(2, 2)].symbol().to_owned(), b[(2, 2)].style());
        let a = at(41_000);
        assert_eq!(dot_of(&a), dot_of(&at(41_700)));
        assert_eq!(dot_of(&a), dot_of(&at(42_300)));
        assert!(text(&a).contains("\u{2022} solve"), "{}", text(&a));
        assert_eq!(Motion::from_env_value(Some("1")), Motion::Reduced);
        assert_eq!(Motion::from_env_value(Some("0")), Motion::Full);
        assert_eq!(Motion::from_env_value(None), Motion::Full);
    }

    #[test]
    fn live_height_follows_the_step() {
        assert_eq!(live_height(&view()), 0);
        assert_eq!(live_height(&placing()), 4);
    }
}
