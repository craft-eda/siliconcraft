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
    SEP, clean, clock_text, duration_text, fmt_column, fmt_value, history_text, metric_label,
    metric_shown, metric_text, metric_unit,
};
use crate::snippet::Snippets;
use crate::view::{HistoryItem, IterRow, PhaseRow, PhaseState, RunningStep, View};

/// The widest the bar is drawn, in columns.
const BAR_WIDTH: usize = 20;
/// The most rows of the live area.
pub const MAX_LIVE_ROWS: u16 = 24;
/// The most metric columns of the iteration table.
const MAX_COLUMNS: usize = 6;
/// The smallest area that gets the box.
const MIN_BOX_HEIGHT: usize = 4;
const MIN_BOX_WIDTH: usize = 12;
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
/// bar; a `done` past `total` is a full one.
fn bar(done: u64, total: u64, width: usize) -> String {
    let filled = if total == 0 {
        0
    } else {
        // `done.min(total)` keeps the quotient at most `width`; u128 holds the product.
        let part = u128::from(done.min(total)) * width as u128 / u128::from(total);
        usize::try_from(part).unwrap_or(width)
    };
    let mut text = "\u{2588}".repeat(filled);
    text.push_str(&"\u{2591}".repeat(width - filled));
    text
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

/// `line` cut to `width` columns.
fn clip_line(line: Line<'static>, width: usize) -> Line<'static> {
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

/// `line` cut or padded with spaces to exactly `width` columns.
fn pad_line(line: Line<'static>, width: usize) -> Line<'static> {
    let mut line = clip_line(line, width);
    let have = line.width();
    if have < width {
        line.spans.push(Span::raw(" ".repeat(width - have)));
    }
    line
}

fn head_line(r: &RunningStep, now_ms: u64) -> Vec<Span<'static>> {
    let mut spans = vec![Span::styled(clean(&r.step), bold())];
    if r.command != r.step {
        spans.push(Span::styled(format!("{SEP}{}", clean(&r.command)), dim()));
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
    let Some(p) = &r.progress else {
        return Vec::new();
    };
    // Only progress in a named unit is drawn: `12 / 40 modules`. Job work units never are.
    let mut text = format!("{SEP}{}", bar(p.done, p.total, BAR_WIDTH));
    text.push(' ');
    text.push_str(&fmt_value(units(p.done)));
    text.push_str(" / ");
    text.push_str(&fmt_value(units(p.total)));
    text.push(' ');
    text.push_str(&clean(&p.unit));
    vec![Span::raw(text)]
}

fn values_span(v: &View, r: &RunningStep) -> Option<Span<'static>> {
    let st = v.status();
    if st.step != r.step || st.values.is_empty() {
        return None;
    }
    let text: Vec<String> = st
        .values
        .iter()
        .map(|(n, x)| metric_text(n, *x, Some(&r.command)))
        .collect();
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
    let indent = " ".repeat(2 * row.path.len().saturating_sub(1));
    let name = clean(row.path.last().map_or("", String::as_str));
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

/// The iteration table: a header, one row per iteration and up to two sparklines.
struct IterTable {
    header: Line<'static>,
    rows: Vec<Line<'static>>,
    sparks: Vec<Line<'static>>,
}

impl IterTable {
    fn len(&self) -> usize {
        1 + self.rows.len() + self.sparks.len()
    }

    /// The first `count` lines that matter: the header, the newest rows, then sparklines.
    fn take(self, count: usize) -> Vec<Line<'static>> {
        if count == 0 {
            return Vec::new();
        }
        let body = self.rows.len();
        let mut out = vec![self.header];
        let room = count - 1;
        if room >= body {
            out.extend(self.rows);
            out.extend(self.sparks.into_iter().take(room - body));
        } else {
            out.extend(self.rows.into_iter().skip(body - room));
        }
        out
    }
}

/// The columns: `order` first (the command's summary metrics, in the order of its meta),
/// then the names in the order they came; at most [`MAX_COLUMNS`].
fn iteration_table(rows: &[IterRow], order: &[String], command: &str) -> Option<IterTable> {
    if rows.is_empty() {
        return None;
    }
    let seen = |name: &str| rows.iter().any(|r| r.values.iter().any(|(m, _)| m == name));
    let mut names: Vec<&str> = order
        .iter()
        .map(String::as_str)
        .filter(|n| seen(n))
        .collect();
    for row in rows {
        for (name, _) in &row.values {
            if !names.contains(&name.as_str()) {
                names.push(name);
            }
        }
    }
    names.truncate(MAX_COLUMNS);
    let columns: Vec<Vec<String>> = names
        .iter()
        .map(|name| {
            let values: Vec<Option<f64>> = rows
                .iter()
                .map(|r| {
                    r.values
                        .iter()
                        .find(|(m, _)| m == name)
                        .map(|(_, x)| metric_shown(name, *x))
                })
                .collect();
            fmt_column(&values)
        })
        .collect();
    let labels: Vec<String> = names
        .iter()
        .map(|name| metric_label(name, Some(command)))
        .collect();
    let heads: Vec<String> = names
        .iter()
        .zip(&labels)
        .map(|(name, label)| match metric_unit(name) {
            Some(unit) => format!("{label} {unit}"),
            None => label.clone(),
        })
        .collect();
    let widths: Vec<usize> = heads
        .iter()
        .zip(&columns)
        .map(|(head, cells)| {
            cells
                .iter()
                .map(|c| c.chars().count())
                .chain([head.chars().count()])
                .max()
                .unwrap_or(0)
        })
        .collect();
    let mut head = format!("{:>4}", "iter");
    for (text, w) in heads.iter().zip(&widths) {
        let _ = write!(head, "  {text:>w$}");
    }
    let lines = rows
        .iter()
        .enumerate()
        .map(|(i, row)| {
            let mut text = format!("{:>4}", row.iter);
            for (cells, w) in columns.iter().zip(&widths) {
                let _ = write!(text, "  {:>w$}", cells[i]);
            }
            Line::raw(text)
        })
        .collect();
    let sparks = names
        .iter()
        .zip(&labels)
        .take(2)
        .filter_map(|(name, label)| {
            let series: Vec<f64> = rows
                .iter()
                .filter_map(|r| r.values.iter().find(|(m, _)| m == name).map(|(_, x)| *x))
                .collect();
            (series.len() >= 2).then(|| {
                Line::from(vec![
                    Span::styled(format!("{label} "), dim()),
                    Span::raw(sparkline(&series)),
                ])
            })
        })
        .collect();
    Some(IterTable {
        header: Line::from(Span::styled(head, dim())),
        rows: lines,
        sparks,
    })
}

/// Splits `rest` rows between the phases and the iteration table. The table keeps at least
/// half of them (or all it has, if that is less); the phases take what they need of the
/// remainder; the table gets what the phases leave.
fn split_rows(rest: usize, phases: usize, table: usize) -> (usize, usize) {
    let table_min = table.min(rest / 2);
    let phase_rows = phases.min(rest - table_min);
    (phase_rows, table.min(rest - phase_rows))
}

fn box_edge(left: char, right: char, width: usize) -> Line<'static> {
    Line::from(Span::styled(
        format!(
            "{left}{}{right}",
            "\u{2500}".repeat(width.saturating_sub(2))
        ),
        dim(),
    ))
}

fn box_row(line: Line<'static>, inner: usize) -> Line<'static> {
    let mut spans = vec![Span::styled("\u{2502} ", dim())];
    spans.extend(pad_line(line, inner).spans);
    spans.push(Span::styled(" \u{2502}", dim()));
    Line::from(spans)
}

/// The top edge of the box with the title in it: `╭─ title ───╮`.
fn box_top(title: Line<'static>, width: usize) -> Line<'static> {
    let title = clip_line(title, width - 5);
    let fill = width - 5 - title.width();
    let mut spans = vec![Span::styled("\u{256d}\u{2500} ", dim())];
    spans.extend(title.spans);
    spans.push(Span::styled(
        format!(" {}\u{256e}", "\u{2500}".repeat(fill)),
        dim(),
    ));
    Line::from(spans)
}

/// The rows of the live area for an area of `width` by `height`: a rounded box with the step
/// in its top edge when there is room, else the bare rows.
fn live_lines(
    v: &View,
    now_ms: u64,
    motion: Motion,
    width: usize,
    height: usize,
) -> Vec<Line<'static>> {
    let Some(r) = v.running() else {
        return Vec::new();
    };
    if height == 0 || width == 0 {
        return Vec::new();
    }
    let boxed = height >= MIN_BOX_HEIGHT && width >= MIN_BOX_WIDTH;
    let title = head_line(r, now_ms);
    let order: Vec<String> = if v.status().step == r.step {
        v.status().values.iter().map(|(n, _)| n.clone()).collect()
    } else {
        Vec::new()
    };
    let table = iteration_table(
        &r.iterations.iter().cloned().collect::<Vec<_>>(),
        &order,
        &r.command,
    );

    let mut rows_left = if boxed { height - 2 } else { height - 1 };
    let mut inner = Vec::new();
    let mut head = Line::from(title.clone());
    if r.phases.is_empty() {
        let mut spans = vec![dot(now_ms, motion), Span::raw(" ")];
        if boxed {
            spans.push(Span::raw(clean(&r.command)));
        } else {
            spans.extend(title.clone());
        }
        spans.extend(progress_spans(r));
        spans.extend(values_span(v, r));
        if boxed {
            inner.push(Line::from(spans));
            rows_left = rows_left.saturating_sub(1);
        } else {
            head = Line::from(spans);
        }
    }
    let (phase_rows, table_rows) = split_rows(
        rows_left,
        r.phases.len(),
        table.as_ref().map_or(0, IterTable::len),
    );
    let last_running = r
        .phases
        .iter()
        .rposition(|p| p.state == PhaseState::Running);
    let start = (last_running.unwrap_or(0) + 1).saturating_sub(phase_rows);
    for (i, row) in r.phases.iter().enumerate().skip(start).take(phase_rows) {
        inner.push(phase_line(
            row,
            Some(i) == last_running,
            r,
            v,
            now_ms,
            motion,
        ));
    }
    if let Some(table) = table {
        inner.extend(table.take(table_rows));
    }

    if boxed {
        let mut out = vec![box_top(Line::from(title), width)];
        out.extend(inner.into_iter().map(|l| box_row(l, width - 4)));
        out.push(box_edge('\u{2570}', '\u{256f}', width));
        out
    } else {
        let mut out = vec![clip_line(head, width)];
        out.extend(inner.into_iter().map(|mut l| {
            l.spans.insert(0, Span::raw("  "));
            clip_line(l, width)
        }));
        out
    }
}

/// The rows the live area wants now (0 when no step runs).
#[must_use]
pub fn live_height(v: &View) -> u16 {
    let n = live_lines(v, 0, Motion::Reduced, 1_000, usize::from(MAX_LIVE_ROWS)).len();
    u16::try_from(n).unwrap_or(MAX_LIVE_ROWS)
}

/// Draws the running step in a rounded box: its phases, bar, newest values, iteration table
/// and sparklines. What does not fit is left out (a phase window around the running phase;
/// the newest iteration rows); each row is cut at the right edge. An area under four rows or
/// twelve columns gets the rows without the box.
pub fn draw_live(f: &mut Frame, area: Rect, v: &View, now_ms: u64, motion: Motion) {
    if area.is_empty() {
        return;
    }
    let lines = live_lines(
        v,
        now_ms,
        motion,
        usize::from(area.width),
        usize::from(area.height),
    );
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
    let mut notes = Vec::new();
    if st.skipped > 0 {
        notes.push(format!("{} lines skipped", st.skipped));
    }
    if st.bad_events > 0 {
        notes.push(format!("{} bad events", st.bad_events));
    }
    let skipped =
        (!notes.is_empty()).then(|| Span::styled(notes.join(" \u{b7} "), fg(Color::Yellow)));
    if st.k == 0 {
        let mut spans = counts;
        if let Some(s) = skipped {
            spans.push(Span::styled(" \u{b7} ", dim()));
            spans.push(s);
        }
        return spans;
    }
    let elapsed = match v.running() {
        Some(r) if r.step == st.step => Some(now_ms.saturating_sub(r.began_ms)),
        _ => st.elapsed_ms,
    };
    let command = v
        .running()
        .filter(|r| r.step == st.step)
        .map(|r| r.command.as_str())
        .or_else(|| (!st.command.is_empty()).then_some(st.command.as_str()));
    let sep = || Span::styled(" \u{b7} ", dim());
    let mut spans = vec![
        Span::raw(format!("{}/{} ", st.k, st.n)),
        Span::styled(clean(&st.step), bold()),
    ];
    if let Some(e) = elapsed {
        spans.push(sep());
        spans.push(Span::raw(clock_text(e)));
    }
    if with_values && !st.values.is_empty() {
        let text: Vec<String> = st
            .values
            .iter()
            .map(|(n, x)| metric_text(n, *x, command))
            .collect();
        spans.push(sep());
        spans.push(Span::raw(text.join(" ")));
    }
    if let Some(s) = skipped {
        spans.push(sep());
        spans.push(s);
    }
    spans.push(sep());
    spans.extend(counts);
    spans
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
                "sc {} \u{b7} {} \u{b7} {threads} threads",
                clean(build),
                clean(run_dir)
            ),
            fg(Color::Cyan).add_modifier(Modifier::BOLD),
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
    use std::path::PathBuf;

    use ratatui::buffer::Buffer;
    use sc_api::command::{Command, CommandKind, CommandMeta, Registry as _, Stability};
    use sc_api::diag::{API0001, API0005, Diagnostic};
    use sc_api::event::{Event, EventBody, Metric};
    use sc_app::Registry;
    use sc_app::stream::{SpanKind, StreamEvent};
    use sc_kernel::Ctx;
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
        let path = PathBuf::from(crate::manifest_dir())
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
        let area = Rect::new(0, 0, 112, 5);
        let buf = render(area, |f| draw_live(f, area, &v, 42_000, Motion::Reduced));
        snap("live_place_global", &text(&buf));
    }

    #[test]
    fn live_loop_iterations() {
        let v = looping();
        let area = Rect::new(0, 0, 64, 12);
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
    fn status_line_keeps_short_labels_after_the_step_ends() {
        let mut v = view();
        let begin = StreamEvent::StepBegin {
            step: "s1".into(),
            command: "place.global".into(),
        };
        v.live(&begin, 0);
        v.live(
            &StreamEvent::Metric(Metric {
                step: "s1".into(),
                seq: 0,
                iter: None,
                name: "place.global.area_um2".into(),
                value: 12.5,
            }),
            5,
        );
        let area = Rect::new(0, 0, 100, 1);
        let running = text(&render(area, |f| draw_status(f, area, &v, 9_000)));
        v.record(
            &Event {
                step: "s1".into(),
                body: EventBody::StepEnd {
                    status: StepStatus::Ok,
                    backends: std::collections::BTreeMap::new(),
                },
            },
            10,
        );
        let ended = text(&render(area, |f| draw_status(f, area, &v, 9_000)));
        for shown in [&running, &ended] {
            assert!(shown.contains("area 12.5"), "{shown}");
            assert!(!shown.contains("place.global.area"), "{shown}");
        }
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
            summary: vec![
                ("cells".into(), 17148.0),
                ("timing.wns.setup".into(), -13.98),
            ],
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
    fn a_diagnostic_with_a_span_has_its_snippet_rows() {
        use sc_api::diag::{Code, Location};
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
        use sc_api::diag::{Code, Location};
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
        use sc_api::diag::{Code, Location};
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
    fn the_bar_shows_done_total_and_its_unit() {
        let v = placing();
        let area = Rect::new(0, 0, 112, 5);
        let t = text(&render(area, |f| {
            draw_live(f, area, &v, 42_000, Motion::Reduced);
        }));
        assert!(t.contains("412 / 600 iterations"), "{t}");
        assert!(t.contains('\u{2588}') && t.contains('\u{2591}'), "{t}");
    }

    #[test]
    fn no_unit_no_bar() {
        // The same step with no named progress: the dot and the elapsed time only.
        let mut v = view();
        v.plan(9);
        v.live(&lbegin(), 0);
        v.live(&phase("solve", true), 400);
        assert!(v.running().unwrap().progress.is_none());
        let area = Rect::new(0, 0, 112, 5);
        let t = text(&render(area, |f| {
            draw_live(f, area, &v, 42_000, Motion::Reduced);
        }));
        assert!(!t.contains('\u{2588}') && !t.contains('\u{2591}'), "{t}");
        assert!(!t.contains(" / "), "{t}");
    }

    #[test]
    fn live_height_follows_the_step() {
        assert_eq!(live_height(&view()), 0);
        assert_eq!(live_height(&placing()), 5, "three phases in a box");
    }

    #[test]
    fn bar_edges() {
        let full = "\u{2588}".repeat(20);
        let empty = "\u{2591}".repeat(20);
        let half = format!("{}{}", "\u{2588}".repeat(10), "\u{2591}".repeat(10));
        assert_eq!(bar(0, 0, 20), empty, "unknown total");
        assert_eq!(bar(5, 0, 20), empty, "unknown total with work done");
        assert_eq!(bar(700, 600, 20), full, "done past total");
        assert_eq!(bar(0, 600, 20), empty);
        assert_eq!(bar(600, 600, 20), full);
        assert_eq!(bar(300, 600, 20), half);
        assert_eq!(bar(u64::MAX, u64::MAX, 20), full);
        assert_eq!(bar(u64::MAX, 1, 20), full);
        assert_eq!(
            bar(u64::MAX / 2, u64::MAX, 20)
                .chars()
                .filter(|c| *c == '\u{2588}')
                .count(),
            9
        );
    }

    #[test]
    fn rows_are_split_so_the_table_keeps_its_share() {
        // Plenty of room: everything fits.
        assert_eq!(split_rows(20, 3, 7), (3, 7));
        // Many phases and a table: the table keeps half, the phases the rest.
        assert_eq!(split_rows(10, 30, 7), (5, 5));
        assert_eq!(split_rows(10, 30, 3), (7, 3));
        // Few phases leave the room to the table.
        assert_eq!(split_rows(10, 2, 30), (2, 8));
        // No table: the phases take all.
        assert_eq!(split_rows(10, 30, 0), (10, 0));
        // Nothing to give.
        assert_eq!(split_rows(0, 5, 5), (0, 0));
        assert_eq!(split_rows(1, 5, 5), (1, 0));
    }

    #[test]
    fn many_phases_and_a_loop_in_a_short_area() {
        let mut v = looping();
        for i in 0..12 {
            v.live(&phase(&format!("extra{i:02}"), true), 600);
            v.live(&phase(&format!("extra{i:02}"), false), 700);
        }
        v.live(&phase("last", true), 800);
        // 14 rows: the box takes two, the rest is shared.
        let area = Rect::new(0, 0, 64, 14);
        let buf = render(area, |f| draw_live(f, area, &v, 9_000, Motion::Reduced));
        let shown = text(&buf);
        assert!(shown.contains("iter"), "table header kept\n{shown}");
        assert!(shown.contains("   3  "), "newest iteration kept\n{shown}");
        assert!(shown.contains("last"), "running phase kept\n{shown}");
        assert_eq!(shown.lines().count(), 14, "{shown}");
    }

    #[test]
    fn the_step_is_drawn_in_a_rounded_box() {
        let v = placing();
        let area = Rect::new(0, 0, 40, 5);
        let buf = render(area, |f| draw_live(f, area, &v, 42_000, Motion::Reduced));
        let shown = text(&buf);
        let rows: Vec<&str> = shown.lines().collect();
        assert!(
            rows[0].starts_with("\u{256d}\u{2500} place.global  0:42 "),
            "{shown}"
        );
        assert!(rows[0].ends_with('\u{256e}'), "{shown}");
        assert_eq!(rows[0].chars().count(), 40);
        assert!(
            rows[4].starts_with('\u{2570}') && rows[4].ends_with('\u{256f}'),
            "{shown}"
        );
        for row in &rows[1..4] {
            assert!(row.starts_with("\u{2502} "), "{shown}");
            assert!(row.ends_with(" \u{2502}"), "{shown}");
            assert_eq!(row.chars().count(), 40, "{shown}");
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
        v.live(
            &StreamEvent::Metric(Metric {
                step: evil.into(),
                seq: 0,
                iter: Some(0),
                name: "timing.wns.\u{2069}setup\x1b".into(),
                value: -1.0,
            }),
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
        let area = Rect::new(0, 0, 60, 8);
        let buf = render(area, |f| draw_live(f, area, &v, 1_000, Motion::Reduced));
        assert!(text(&buf).contains("WNS setup"), "{}", text(&buf));
    }

    #[test]
    fn columns_follow_the_summary_order_and_the_table_has_units() {
        let v = looping();
        let area = Rect::new(0, 0, 80, 14);
        let buf = render(area, |f| draw_live(f, area, &v, 9_000, Motion::Reduced));
        let shown = text(&buf);
        let header = shown.lines().find(|l| l.contains("iter")).unwrap();
        let wns = header.find("WNS setup ns").unwrap();
        let tns = header.find("TNS setup ns").unwrap();
        let area_col = header.find("area um\u{b2}").unwrap();
        assert!(wns < tns && tns < area_col, "{header}");
        assert!(shown.contains("WNS setup \u{2581}"), "{shown}");
        assert!(shown.contains("TNS setup \u{2581}"), "{shown}");
        assert!(
            !shown.contains("area \u{2581}"),
            "only two sparklines\n{shown}"
        );
    }
}
