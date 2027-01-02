//! The live frame of `siliconcraft run`: a rounded box with the phases of the step, the running units
//! and, when a loop is open, its table, chart and detail widget.
//!
//! The frame reads the terminal-free view of the running step ([`RunView`]) and the time as
//! `now_ms`; it holds no state. From [`NARROW_COLS`] columns, and with an open loop, it has two
//! columns: the work column on the left and the table, the chart and the detail widget on the
//! right. Narrower, or without a loop, it has one column: the running phase, the bar, the
//! running units, then the table and a row of sparklines. Short of room the detail widget goes
//! first, then the chart (it becomes the row of sparklines). The innermost open loop owns the
//! table, chart and detail; an outer open loop is one line in the work column.

use std::fmt::Write as _;
use std::sync::OnceLock;

use craft_api::progress::{Detail, Field, Good, Kind};
use craft_core::fit_name::fit_name;
use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::symbols::{self, Marker};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Axis, Bar, BarChart, Block, BorderType, Cell, Chart, Dataset, GraphType, LineGauge, Paragraph,
    Row as TableRow, Sparkline, SparklineBar, Table,
};
use unicode_width::UnicodeWidthStr;

use super::draw::{Motion, bold, clip_line, dim, fg};
use super::shimmer::{blink_dot, shimmer_spans, truecolor_from};
use super::terminal::Frame;
use crate::loopview::{
    Col as LvCol, LoopView, Row, Tone, columns, delta, fmt_field, frame_height, group_text,
    head_of, headline_fields, shown, target_tone, value_tone,
};
use crate::plain::{clean, clock_text, duration_text, fmt_fixed, fmt_value};
use crate::view::{NamedProgress, PhaseRow, PhaseState, RunningStep, View};

/// Below this many columns the frame has one column.
pub const NARROW_COLS: u16 = 100;
/// The share of the inner width of the work column, in percent.
const WORK_PERCENT: u16 = 35;
/// The rows of the chart region with the chart and the detail widget.
const CHART_ROWS: u16 = 6;
/// The fewest rows of a chart alone: title, two rows of plot and the axis.
const CHART_ONLY_ROWS: u16 = 4;
/// The fewest columns of the chart.
const MIN_CHART_COLS: u16 = 28;
/// The fewest columns of the detail widget.
const MIN_DETAIL_COLS: u16 = 22;
/// The fewest rows of the table: the header, the first and the newest row.
const MIN_TABLE_ROWS: u16 = 3;
/// The most body rows the table asks for.
const MAX_BODY_ROWS: usize = 8;
/// The smallest area that gets the box.
const MIN_FRAME_ROWS: u16 = 4;
const MIN_FRAME_COLS: u16 = 12;
/// The widest the bar is drawn next to its text.
const GAUGE_COLS: u16 = 35;
/// The widest a sparkline is drawn.
const SPARK_COLS: usize = 24;
/// The most running names in a line; the rest is counted.
const MAX_NAMES: usize = 3;
/// The fewest columns of one running name.
const MIN_NAME_COLS: usize = 14;
/// The separator of the dim parts of a line.
const DOT: &str = " \u{b7} ";
/// The dim label of the target line.
const TARGET_LABEL: &str = "target";

/// The running step as the frame draws it.
#[derive(Debug, Clone, Copy)]
pub struct RunView<'a> {
    /// The step.
    pub running: &'a RunningStep,
    /// The threads of the run, when the view knows them.
    pub threads: Option<u32>,
    /// Whether the running phase moves (a blinking dot and a shimmer on its name).
    pub motion: Motion,
    /// Whether the terminal has true colour (the shimmer then blends greys).
    pub truecolor: bool,
}

impl<'a> RunView<'a> {
    /// The running step of `v`, if one runs.
    #[must_use]
    pub fn of(v: &'a View) -> Option<RunView<'a>> {
        v.running().map(|running| RunView {
            running,
            threads: v.threads(),
            motion: Motion::Reduced,
            truecolor: false,
        })
    }

    /// The same view with `motion`, and `truecolor` from `COLORTERM`.
    #[must_use]
    pub fn moving(self, motion: Motion) -> RunView<'a> {
        RunView {
            motion,
            truecolor: look().truecolor,
            ..self
        }
    }

    fn frame(&self) -> Option<&'a LoopView> {
        self.running.loops.frame()
    }

    /// The headline of the open loop for the status line: `overflow 0.184 → 0.10`, the target
    /// only when it is the target of the headline field.
    #[must_use]
    pub fn headline(&self) -> Option<String> {
        let lv = self.frame()?;
        let fi = *headline_fields(lv.kind).first()?;
        let field = &lv.kind.fields[fi];
        let now = lv.newest.back()?.values.get(fi)?;
        let mut text = format!("{} {}", field.label, shown(field, *now));
        if let Some((name, target)) = lv.target()
            && name == field.name
        {
            let _ = write!(text, " \u{2192} {}", shown(field, target));
        }
        Some(text)
    }
}

/// The terminal facts the frame needs, decided once at start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Look {
    /// The marker of the chart.
    pub marker: Marker,
    /// Whether the terminal has true colour.
    pub truecolor: bool,
}

/// The look from the braille probe and, when the terminal gave no answer (`None`), from the name
/// of the terminal ([`marker_for_term`]).
#[must_use]
pub fn look_from(probe: Option<bool>, term: Option<&str>, colorterm: Option<&str>) -> Look {
    let marker = match probe {
        Some(true) => Marker::Braille,
        Some(false) => Marker::HalfBlock,
        None => marker_for_term(term),
    };
    Look {
        marker,
        truecolor: truecolor_from(colorterm),
    }
}

static LOOK: OnceLock<Look> = OnceLock::new();

/// Fixes the look for the run with the answer of the braille probe. The first call wins; the
/// environment is read here and never again.
pub fn set_look(braille: Option<bool>) {
    let term = std::env::var("TERM").ok();
    let colorterm = std::env::var("COLORTERM").ok();
    let _ = LOOK.set(look_from(braille, term.as_deref(), colorterm.as_deref()));
}

/// The look of the run; without [`set_look`] it comes from the environment, read once.
#[must_use]
pub fn look() -> Look {
    *LOOK.get_or_init(|| {
        look_from(
            None,
            std::env::var("TERM").ok().as_deref(),
            std::env::var("COLORTERM").ok().as_deref(),
        )
    })
}

/// The marker of the chart for a terminal: braille dots, except on the Linux console and a dumb
/// terminal, whose fonts have no braille patterns; they get half blocks.
#[must_use]
pub fn marker_for_term(term: Option<&str>) -> Marker {
    match term {
        Some("linux" | "dumb") => Marker::HalfBlock,
        _ => Marker::Braille,
    }
}

fn u(n: usize) -> u16 {
    u16::try_from(n).unwrap_or(u16::MAX)
}

/// The width of `text` in cells (one per character).
fn cells(text: &str) -> usize {
    UnicodeWidthStr::width(text)
}

fn tone_style(t: Tone) -> Style {
    match t {
        Tone::Good => fg(Color::Green),
        Tone::Bad => fg(Color::Red),
        Tone::Neutral => Style::default(),
    }
}

fn delta_style(t: Tone) -> Style {
    match t {
        Tone::Neutral => dim(),
        t => tone_style(t),
    }
}

// ---- the work column -------------------------------------------------------------------

/// One row of the work column.
enum WorkRow {
    Line(Line<'static>),
    /// A bar of `ratio`, then `tail` on the same row.
    Gauge {
        ratio: f64,
        tail: Vec<Span<'static>>,
    },
}

/// The rows of the work column: the phases before the running one, the running phase with its
/// bar and units, the phases to come.
struct Work {
    before: Vec<WorkRow>,
    core: Vec<WorkRow>,
    after: Vec<WorkRow>,
}

impl Work {
    fn len(&self) -> usize {
        self.before.len() + self.core.len() + self.after.len()
    }

    /// The rows that fit `height`: what is to come goes first, then the finished phases, then
    /// the end of the running part.
    fn fit(mut self, height: usize) -> Vec<WorkRow> {
        let mut over = self.len().saturating_sub(height);
        let cut = over.min(self.after.len());
        self.after.truncate(self.after.len() - cut);
        over -= cut;
        let cut = over.min(self.before.len());
        self.before.drain(..cut);
        over -= cut;
        self.core
            .truncate(self.core.len() - over.min(self.core.len()));
        self.before
            .into_iter()
            .chain(self.core)
            .chain(self.after)
            .collect()
    }
}

fn units_text(n: u64) -> String {
    // A count of work does not reach 2^53.
    #[allow(clippy::cast_precision_loss)]
    fmt_value(n as f64)
}

fn progress_text(p: &NamedProgress) -> String {
    format!(
        "{} / {} {}",
        units_text(p.done),
        units_text(p.total),
        clean(&p.unit)
    )
}

fn ratio(done: u64, total: u64) -> f64 {
    if total == 0 {
        0.0
    } else {
        // Counts past 2^53 lose their last digits, which a bar does not show.
        #[allow(clippy::cast_precision_loss)]
        let r = done as f64 / total as f64;
        r.clamp(0.0, 1.0)
    }
}

/// The text of the target of a loop, with the value of its run: `stops at overflow 0.10`.
fn stop_text(lv: &LoopView) -> Option<String> {
    let kind = lv.kind;
    let (name, value) = lv.target()?;
    Some(match kind.fields.iter().find(|f| f.name == name) {
        Some(f) => format!("stops at {} {}", f.label, shown(f, value)),
        None => format!("stops at {name} {}", fmt_value(value)),
    })
}

/// `iter 300` and dim `of ≤ 1 000 · stops at overflow 0.10`.
fn iter_spans(lv: &LoopView, with_stop: bool) -> Vec<Span<'static>> {
    let iter = lv.newest.back().map_or(0, |r| r.iter);
    let mut spans = vec![Span::raw(format!("iter {iter}"))];
    let mut rest = String::new();
    if let Some(l) = lv.limit {
        let _ = write!(rest, " of \u{2264} {}", fmt_fixed(f64::from(l), 0));
    }
    if with_stop && let Some(t) = stop_text(lv) {
        rest.push_str(if rest.is_empty() { " " } else { DOT });
        rest.push_str(&t);
    }
    if !rest.is_empty() {
        spans.push(Span::styled(rest, dim()));
    }
    spans
}

fn phase_row_line(
    run: &RunView,
    row: &PhaseRow,
    name_w: usize,
    now_ms: u64,
    extra: Vec<Span<'static>>,
) -> Line<'static> {
    let depth = row.path.len().saturating_sub(1);
    let name = clean(&row.label());
    let pad = " ".repeat(name_w.saturating_sub(2 * depth + 2 + cells(&name)));
    let mut spans = vec![Span::raw(" ".repeat(2 * depth))];
    match row.state {
        PhaseState::Done => {
            spans.push(Span::styled("\u{2713} ", fg(Color::Green)));
            spans.push(Span::raw(name));
            if let Some(ms) = row.elapsed_ms {
                spans.push(Span::raw(pad));
                spans.push(Span::raw(format!("  {}", duration_text(ms))));
            }
        }
        PhaseState::Pending => {
            spans.push(Span::styled("\u{b7} ", dim()));
            spans.push(Span::styled(name, dim()));
        }
        PhaseState::Running => {
            match run.motion {
                Motion::Reduced => {
                    spans.push(Span::styled("\u{2022}", fg(Color::Yellow)));
                    spans.push(Span::raw(" "));
                    spans.push(Span::styled(name, bold()));
                }
                Motion::Full => {
                    spans.push(blink_dot(now_ms));
                    spans.push(Span::raw(" "));
                    spans.extend(shimmer_spans(&name, now_ms, run.truecolor));
                }
            }
            if let Some(b) = row.began_ms {
                spans.push(Span::raw(pad));
                spans.push(Span::raw(format!(
                    "  {}",
                    clock_text(row.total_ms.saturating_add(now_ms.saturating_sub(b)))
                )));
            }
        }
    }
    spans.extend(extra);
    Line::from(spans)
}

/// The running names of the phase `path`: `running` and the names cut in the middle, `+N`.
fn units_line(run: &RunView, path: &[String], width: usize) -> Option<WorkRow> {
    let units = &run.running.units;
    let u = units
        .iter()
        .find(|u| u.path == path)
        .or_else(|| units.iter().find(|u| u.path.is_empty()))?;
    if u.keys.is_empty() && u.more == 0 {
        return None;
    }
    let total = u.keys.len() as u64 + u.more;
    let avail = width.saturating_sub(2 + "running ".len());
    let plus_w = |shown: usize| {
        let rest = total - shown as u64;
        if rest == 0 {
            0
        } else {
            2 + rest.to_string().len()
        }
    };
    let mut k = u.keys.len().min(1);
    for n in 2..=u.keys.len().min(MAX_NAMES) {
        let room = avail.saturating_sub(n - 1 + plus_w(n));
        if room / n >= MIN_NAME_COLS {
            k = n;
        }
    }
    let mut spans = vec![Span::raw("  running")];
    if let Some(name_w) = avail
        .saturating_sub(k.saturating_sub(1) + plus_w(k))
        .checked_div(k)
    {
        #[allow(clippy::cast_precision_loss)]
        let measure = |s: &str| cells(s) as f32;
        for key in u.keys.iter().take(k) {
            #[allow(clippy::cast_precision_loss)]
            let w = name_w.max(1) as f32;
            spans.push(Span::raw(" "));
            spans.push(Span::styled(
                fit_name(&clean(key), w, &measure),
                fg(Color::Cyan),
            ));
        }
    }
    let rest = total - k as u64;
    if rest > 0 {
        spans.push(Span::styled(format!(" +{rest}"), dim()));
    }
    Some(WorkRow::Line(Line::from(spans)))
}

/// One line for each open loop that does not own the frame.
fn outer_lines(run: &RunView, frame: Option<&LoopView>) -> Vec<WorkRow> {
    run.running
        .loops
        .all()
        .iter()
        .filter(|l| l.stop.is_none() && frame.is_none_or(|f| !std::ptr::eq(*l, f)))
        .map(|l| {
            let mut spans = vec![Span::styled("  in ", dim()), Span::raw(l.kind.name)];
            if !l.newest.is_empty() {
                spans.push(Span::raw(" "));
                spans.extend(iter_spans(l, false));
            }
            WorkRow::Line(Line::from(spans))
        })
        .collect()
}

/// The phase rows and the rows under the running phase. `wide` is the work column of the
/// two-column frame. `tree` shows every phase; else only the running phase (the one column
/// of a loop, which has its table under it).
fn work_rows(run: &RunView, wide: bool, tree: bool, width: u16, now_ms: u64) -> Work {
    let r = run.running;
    let lv = run.frame();
    let last = r
        .phases
        .iter()
        .rposition(|p| p.state == PhaseState::Running);
    let name_w = r
        .phases
        .iter()
        .map(|p| 2 * p.path.len().saturating_sub(1) + 2 + cells(&clean(&p.label())))
        .max()
        .unwrap_or(0);
    let iter_extra = |wide: bool| match lv {
        Some(l) if !wide && !l.newest.is_empty() => {
            let mut s = vec![Span::raw("  ")];
            s.extend(iter_spans(l, false));
            s
        }
        _ => Vec::new(),
    };
    let mut work = Work {
        before: Vec::new(),
        core: Vec::new(),
        after: Vec::new(),
    };
    let path: Vec<String> = last.map_or_else(Vec::new, |i| r.phases[i].path.clone());
    if let Some(i) = last {
        {
            if tree {
                for p in &r.phases[..i] {
                    work.before.push(WorkRow::Line(phase_row_line(
                        run,
                        p,
                        name_w,
                        now_ms,
                        Vec::new(),
                    )));
                }
                for p in &r.phases[i + 1..] {
                    work.after.push(WorkRow::Line(phase_row_line(
                        run,
                        p,
                        name_w,
                        now_ms,
                        Vec::new(),
                    )));
                }
            }
            work.core.push(WorkRow::Line(phase_row_line(
                run,
                &r.phases[i],
                if tree { name_w } else { 0 },
                now_ms,
                iter_extra(wide),
            )));
        }
    } else {
        {
            if tree {
                for p in &r.phases {
                    work.before.push(WorkRow::Line(phase_row_line(
                        run,
                        p,
                        name_w,
                        now_ms,
                        Vec::new(),
                    )));
                }
            }
            if r.phases.is_empty() {
                let mut spans = vec![
                    Span::styled("\u{2022} ", fg(Color::Yellow)),
                    Span::styled(clean(&r.command), bold()),
                    Span::raw(format!(
                        "  {}",
                        clock_text(now_ms.saturating_sub(r.began_ms))
                    )),
                ];
                spans.extend(iter_extra(wide));
                work.core.push(WorkRow::Line(Line::from(spans)));
            }
        }
    }
    work.core.extend(gauge_rows(run, wide, width));
    work.core.extend(units_line(run, &path, usize::from(width)));
    work.core.extend(outer_lines(run, lv));
    work
}

/// The bar of the running phase and the text next to it.
fn gauge_rows(run: &RunView, wide: bool, width: u16) -> Vec<WorkRow> {
    let lv = run.frame();
    let progress = run.running.progress.as_ref();
    let by_iter = lv.and_then(|l| {
        let iter = l.newest.back()?.iter;
        l.limit
            .filter(|n| *n > 0)
            .map(|n| ratio(u64::from(iter), u64::from(n)))
    });
    let mut rows = Vec::new();
    if wide && let Some(l) = lv {
        if let Some(r) = by_iter {
            rows.push(WorkRow::Gauge {
                ratio: r,
                tail: Vec::new(),
            });
        }
        if !l.newest.is_empty() {
            let mut s = vec![Span::raw("  ")];
            s.extend(iter_spans(l, true));
            rows.push(WorkRow::Line(Line::from(s)));
        }
        if let Some(p) = progress {
            rows.push(WorkRow::Line(Line::from(vec![
                Span::raw("  "),
                Span::styled(progress_text(p), dim()),
            ])));
        }
        return rows;
    }
    let _ = width;
    match (progress, by_iter) {
        (Some(p), _) => rows.push(WorkRow::Gauge {
            ratio: ratio(p.done, p.total),
            tail: vec![Span::raw(format!(" {}", progress_text(p)))],
        }),
        (None, Some(r)) => rows.push(WorkRow::Gauge {
            ratio: r,
            tail: Vec::new(),
        }),
        (None, None) => {}
    }
    rows
}

fn render_work(f: &mut Frame, area: Rect, rows: &[WorkRow], wide: bool) {
    for (i, row) in rows.iter().enumerate().take(usize::from(area.height)) {
        let r = Rect::new(area.x, area.y + u(i), area.width, 1);
        match row {
            WorkRow::Line(l) => {
                f.render_widget(
                    Paragraph::new(clip_line(l.clone(), usize::from(r.width))),
                    r,
                );
            }
            WorkRow::Gauge { ratio, tail } => {
                let indent = 1.min(r.width);
                let inner = Rect::new(r.x + indent, r.y, r.width - indent, 1);
                let tail_w: usize = tail.iter().map(|s| cells(&s.content)).sum();
                let bar_w = if wide || tail.is_empty() {
                    inner.width
                } else {
                    GAUGE_COLS.min(inner.width / 2).max(1)
                };
                let bar = Rect::new(inner.x, inner.y, bar_w, 1);
                f.render_widget(
                    LineGauge::default()
                        .ratio(*ratio)
                        .filled_symbol(symbols::line::THICK.horizontal)
                        .unfilled_symbol(symbols::line::THICK.horizontal)
                        .filled_style(fg(Color::Blue))
                        .unfilled_style(dim())
                        .label(""),
                    bar,
                );
                if tail_w > 0 && inner.width > bar_w {
                    let t = Rect::new(inner.x + bar_w, inner.y, inner.width - bar_w, 1);
                    f.render_widget(Paragraph::new(Line::from(tail.clone())), t);
                }
            }
        }
    }
}

// ---- the table ------------------------------------------------------------------------

/// A row of the table.
enum Pick<'a> {
    First(&'a Row),
    Dots,
    Row {
        row: &'a Row,
        prev: Option<&'a Row>,
        newest: bool,
    },
}

/// The rows the table shows within `body` rows. Wide: the first row, `···` for the rows left
/// out, the newest rows. Narrow: the first and the newest row.
fn picks(lv: &LoopView, body: usize, narrow: bool) -> Vec<Pick<'_>> {
    let Some(first) = lv.first.as_ref() else {
        return Vec::new();
    };
    let start = usize::from(lv.newest.front().is_some_and(|r| r.iter == first.iter));
    let len = lv.newest.len();
    let at = |p: usize| Pick::Row {
        row: &lv.newest[p],
        prev: p.checked_sub(1).map(|q| &lv.newest[q]),
        newest: p + 1 == len,
    };
    if start >= len {
        return vec![Pick::Row {
            row: first,
            prev: None,
            newest: true,
        }];
    }
    let tail = len - start;
    if narrow {
        return if body >= 2 {
            vec![Pick::First(first), at(len - 1)]
        } else {
            vec![at(len - 1)]
        };
    }
    if tail < body {
        let mut out = vec![Pick::First(first)];
        out.extend((start..len).map(at));
        out
    } else if body >= 3 {
        let mut out = vec![Pick::First(first), Pick::Dots];
        out.extend((len - (body - 2)..len).map(at));
        out
    } else if body == 2 {
        vec![Pick::First(first), at(len - 1)]
    } else if body == 1 {
        vec![at(len - 1)]
    } else {
        Vec::new()
    }
}

/// The body rows a table asks for.
fn want_body(lv: &LoopView) -> usize {
    let start = usize::from(
        lv.first
            .as_ref()
            .zip(lv.newest.front())
            .is_some_and(|(f, n)| f.iter == n.iter),
    );
    (1 + lv.newest.len().saturating_sub(start)).min(MAX_BODY_ROWS)
}

/// One cell: the value, its tone and the change from the row before.
struct CellText {
    value: String,
    tone: Tone,
    delta: Option<(String, Tone)>,
}

fn cell_of(field: &Field, v: f64, prev: Option<f64>) -> CellText {
    let tone = if v.is_finite() {
        value_tone(field, v)
    } else {
        Tone::Neutral
    };
    let delta = prev
        .filter(|p| p.is_finite() && v.is_finite())
        .and_then(|p| {
            let (arrow, t) = delta(field, p, v);
            (arrow != ' ').then(|| {
                (
                    format!("{arrow}{}", fmt_field(field, (v - p).abs() * field.scale)),
                    t,
                )
            })
        });
    CellText {
        value: shown(field, v),
        tone,
        delta,
    }
}

/// The columns of the table and their widths. A group column is one left-aligned text cell
/// (`group` holds the fields it joins, `field` is the first of them).
struct Col {
    field: usize,
    group: Option<Vec<usize>>,
    head: String,
    vw: usize,
    dw: usize,
}

impl Col {
    /// The column of a field or of a group, with no width yet.
    fn new(kind: &Kind, spec: &LvCol) -> Col {
        match spec {
            LvCol::Field(i) => Col {
                field: *i,
                group: None,
                head: head_of(&kind.fields[*i]),
                vw: 0,
                dw: 0,
            },
            LvCol::Group { name, fields } => Col {
                field: fields[0],
                group: Some(fields.clone()),
                head: (*name).to_owned(),
                vw: 0,
                dw: 0,
            },
        }
    }

    /// The head in the width of the column: a number column is right-aligned, a group left.
    fn head_text(&self) -> String {
        if self.group.is_some() {
            format!("{:<w$}", self.head, w = self.width())
        } else {
            format!("{:>w$}", self.head, w = self.width())
        }
    }

    fn width(&self) -> usize {
        let body = self.vw + if self.dw > 0 { 1 + self.dw } else { 0 };
        body.max(cells(&self.head))
    }
}

/// The table of the loop in `width` columns: the header, then `picks`. Columns that do not fit
/// are left out from the right; so is a group column that does not fit (the fields of a group
/// share one text cell, see `craft_api::progress::Field::group`).
fn table_widget(lv: &LoopView, picks: &[Pick<'_>], width: u16) -> Table<'static> {
    let kind = lv.kind;
    let grid: Vec<Option<Vec<CellText>>> = picks
        .iter()
        .map(|p| match p {
            Pick::Dots => None,
            Pick::First(r) => Some(cells_of(kind, lv.target(), r, None, false)),
            Pick::Row { row, prev, .. } => Some(cells_of(kind, lv.target(), row, *prev, true)),
        })
        .collect();
    let sources: Vec<Option<&Row>> = picks
        .iter()
        .map(|p| match p {
            Pick::Dots => None,
            Pick::First(r) | Pick::Row { row: r, .. } => Some(*r),
        })
        .collect();
    let iter_w = picks
        .iter()
        .filter_map(|p| match p {
            Pick::First(r) | Pick::Row { row: r, .. } => Some(r.iter.to_string().len()),
            Pick::Dots => None,
        })
        .chain([4])
        .max()
        .unwrap_or(4);
    let mut cols: Vec<Col> = Vec::new();
    let mut used = iter_w;
    for spec in columns(kind, false) {
        let mut col = Col::new(kind, &spec);
        let i = col.field;
        if let Some(fields) = &col.group {
            for r in sources.iter().flatten() {
                col.vw = col
                    .vw
                    .max(cells(&clean(&group_text(kind, fields, &r.values))));
            }
        } else {
            for row in grid.iter().flatten() {
                col.vw = col.vw.max(cells(&row[i].value));
                if let Some((d, _)) = &row[i].delta {
                    col.dw = col.dw.max(cells(d));
                }
            }
        }
        if used + 2 + col.width() > usize::from(width) {
            break;
        }
        used += 2 + col.width();
        cols.push(col);
    }
    let header = {
        let mut cs = vec![Cell::from(Line::from(format!("{:>iter_w$}", "iter")))];
        cs.extend(cols.iter().map(|c| Cell::from(Line::from(c.head_text()))));
        TableRow::new(cs).style(bold().fg(Color::Gray))
    };
    let mut rows = Vec::new();
    for ((p, cells_row), source) in picks.iter().zip(&grid).zip(&sources) {
        let (iter_text, style) = match p {
            Pick::Dots => ("\u{b7}\u{b7}\u{b7}".to_owned(), dim()),
            Pick::First(r) => (r.iter.to_string(), dim()),
            Pick::Row { row, newest, .. } => (
                row.iter.to_string(),
                if *newest { bold() } else { Style::default() },
            ),
        };
        let mut cs = vec![Cell::from(Line::from(format!("{iter_text:>iter_w$}")))];
        for c in &cols {
            let line = match (cells_row, source, &c.group) {
                (Some(_), Some(r), Some(fields)) => Line::from(format!(
                    "{:<w$}",
                    clean(&group_text(kind, fields, &r.values)),
                    w = c.width()
                )),
                (Some(row), _, None) => cell_line(&row[c.field], c, matches!(p, Pick::First(_))),
                _ => Line::from(""),
            };
            cs.push(Cell::from(line));
        }
        rows.push(TableRow::new(cs).style(style));
    }
    let mut widths = vec![Constraint::Length(u(iter_w))];
    widths.extend(cols.iter().map(|c| Constraint::Length(u(c.width()))));
    Table::new(rows, widths).header(header).column_spacing(2)
}

/// The cells of a row. A field that is the target of the loop is bad on the wrong side of the
/// target of this run (above it when smaller is better, below it when larger is), else good.
fn cells_of(
    kind: &Kind,
    target: Option<(&'static str, f64)>,
    row: &Row,
    prev: Option<&Row>,
    deltas: bool,
) -> Vec<CellText> {
    kind.fields
        .iter()
        .enumerate()
        .map(|(i, f)| {
            let v = row.values.get(i).copied().unwrap_or(f64::NAN);
            let p = prev
                .filter(|_| deltas)
                .and_then(|p| p.values.get(i).copied());
            let mut cell = cell_of(f, v, p);
            if let Some(tone) = target_tone(f, target, v) {
                cell.tone = tone;
            }
            cell
        })
        .collect()
}

/// A cell right-aligned in its column: the value, then the change in its own colour. The
/// first row is the baseline and keeps no colour.
fn cell_line(cell: &CellText, col: &Col, baseline: bool) -> Line<'static> {
    let mut spans = Vec::new();
    let body = col.vw + if col.dw > 0 { 1 + col.dw } else { 0 };
    spans.push(Span::raw(" ".repeat(col.width() - body)));
    let style = if baseline {
        Style::default()
    } else {
        tone_style(cell.tone)
    };
    spans.push(Span::styled(
        format!("{:>w$}", cell.value, w = col.vw),
        style,
    ));
    if col.dw > 0 {
        match &cell.delta {
            Some((d, t)) => {
                spans.push(Span::raw(" "));
                spans.push(Span::styled(
                    format!("{d:<w$}", w = col.dw),
                    delta_style(*t),
                ));
            }
            None => spans.push(Span::raw(" ".repeat(1 + col.dw))),
        }
    }
    Line::from(spans)
}

// ---- the chart --------------------------------------------------------------------------

/// The series of field `fi` as (iteration, value in the shown unit), a bucket giving its two
/// ends so that a spike stays. Each bucket enters from the end nearer to the last point.
fn series_points(lv: &LoopView, fi: usize) -> Vec<(f64, f64)> {
    let scale = lv.kind.fields[fi].scale;
    let mut out: Vec<(f64, f64)> = Vec::new();
    for (x, lo, hi) in lv.series[fi].points() {
        let (lo, hi) = (lo * scale, hi * scale);
        let near_lo = out
            .last()
            .is_none_or(|(_, y)| (y - lo).abs() <= (y - hi).abs());
        if near_lo {
            out.push((x, lo));
            if (hi - lo).abs() > f64::EPSILON {
                out.push((x, hi));
            }
        } else {
            out.push((x, hi));
            if (hi - lo).abs() > f64::EPSILON {
                out.push((x, lo));
            }
        }
    }
    out
}

/// The colour of a chart point: red at the start toward green at the target (red, yellow,
/// green by thirds); with no target the tone of the value; blue with neither.
fn point_color(field: &Field, y: f64, start: f64, target: Option<f64>) -> Color {
    if let Some(t) = target
        && (t - start).abs() > f64::EPSILON
    {
        let f = ((y - start) / (t - start)).clamp(0.0, 1.0);
        return if f < 1.0 / 3.0 {
            Color::Red
        } else if f < 2.0 / 3.0 {
            Color::Yellow
        } else {
            Color::Green
        };
    }
    if field.bad_if_below.is_some() || field.bad_if_above.is_some() {
        return match value_tone(field, y / field.scale) {
            Tone::Bad => Color::Red,
            _ => Color::Green,
        };
    }
    Color::Blue
}

/// Runs of the same colour. Each run starts at the last point of the one before, so the line
/// has no gap.
fn color_runs(
    field: &Field,
    pts: &[(f64, f64)],
    target: Option<f64>,
) -> Vec<(Color, Vec<(f64, f64)>)> {
    let Some(&(_, start)) = pts.first() else {
        return Vec::new();
    };
    let mut runs: Vec<(Color, Vec<(f64, f64)>)> = Vec::new();
    for &p in pts {
        let c = point_color(field, p.1, start, target);
        match runs.last_mut() {
            Some((rc, v)) if *rc == c => v.push(p),
            Some((_, v)) => {
                let join = v.last().copied();
                runs.push((c, join.into_iter().chain([p]).collect()));
            }
            None => runs.push((c, vec![p])),
        }
    }
    runs
}

/// Puts `text` at (`x`, `y`) in `style`, cut at `right`.
fn put(buf: &mut Buffer, x: u16, y: u16, text: &str, style: Style, right: u16) {
    for (at, ch) in (x..right).zip(text.chars()) {
        buf[(at, y)].set_char(ch).set_style(style);
    }
}

/// The row of `value` in a plot of `h` rows from `lo` to `hi` (the bottom row is 0).
fn plot_row(value: f64, lo: f64, hi: f64, h: u16) -> u16 {
    let t = ((value - lo) / (hi - lo)).clamp(0.0, 1.0);
    // `t` is in 0..=1, so the product is below `h`.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let r = (t * f64::from(h.saturating_sub(1))).round() as u16;
    r
}

/// The column of `x` in a plot of `w` columns from `lo` to `hi`.
fn plot_col(x: f64, lo: f64, hi: f64, w: u16) -> u16 {
    let t = ((x - lo) / (hi - lo)).clamp(0.0, 1.0);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let c = (t * f64::from(w.saturating_sub(1))).round() as u16;
    c
}

/// The bounds of an axis, made at least a little wide.
fn bounds(lo: f64, hi: f64) -> (f64, f64) {
    if hi - lo > 1e-12 {
        (lo, hi)
    } else {
        let pad = if lo == 0.0 { 1.0 } else { lo.abs() * 0.05 };
        (lo - pad, hi + pad)
    }
}

/// Draws the chart of the headline field in `area`: the title, the plot with the dashed target
/// line, the y labels at the top and at the target, and the x axis with ticks and `iter`.
fn draw_chart(f: &mut Frame, area: Rect, lv: &LoopView, marker: Marker) {
    let kind = lv.kind;
    let Some(&fi) = headline_fields(kind).first() else {
        return;
    };
    let field = &kind.fields[fi];
    let pts = series_points(lv, fi);
    let Some(&(xe, _)) = pts.last() else {
        return;
    };
    let target = lv
        .target()
        .filter(|(n, _)| *n == field.name)
        .map(|(_, v)| v * field.scale);
    let y_lo = pts
        .iter()
        .map(|p| p.1)
        .chain(target)
        .fold(f64::INFINITY, f64::min);
    let y_hi = pts
        .iter()
        .map(|p| p.1)
        .chain(target)
        .fold(f64::NEG_INFINITY, f64::max);
    let (y_lo, y_hi) = bounds(y_lo, y_hi);
    let x0 = pts.first().map_or(0.0, |p| p.0);
    let x1 = lv.limit.map_or(xe, f64::from).max(xe);
    let (x0, x1) = bounds(x0, x1);

    let label = |v: f64| fmt_field(field, v);
    let (hi_t, lo_t) = (label(y_hi), label(y_lo));
    let target_t = target.map(label);
    let lw = [Some(&hi_t), Some(&lo_t), target_t.as_ref()]
        .into_iter()
        .flatten()
        .map(|s| cells(s))
        .max()
        .unwrap_or(0);
    let lw = u(lw);
    if area.width < lw + 2 + 8 || area.height < CHART_ONLY_ROWS {
        return;
    }
    let g = Rect::new(
        area.x + lw + 1,
        area.y + 1,
        area.width - lw - 1,
        area.height - 2,
    );
    f.render_widget(
        Paragraph::new(Span::styled(field.label.to_owned(), bold())),
        Rect::new(area.x, area.y, area.width, 1),
    );

    let runs = color_runs(field, &pts, target);
    let sets: Vec<Dataset<'_>> = runs
        .iter()
        .map(|(c, data)| {
            Dataset::default()
                .marker(marker)
                .graph_type(GraphType::Line)
                .style(fg(*c))
                .data(data)
        })
        .collect();
    f.render_widget(
        Chart::new(sets)
            .x_axis(Axis::default().bounds([x0, x1]))
            .y_axis(Axis::default().bounds([y_lo, y_hi])),
        g,
    );

    let axes = Axes {
        area,
        g,
        lw,
        field,
        pts: &pts,
        target,
        hi_t,
        lo_t,
        target_t,
        x: (x0, x1),
        y: (y_lo, y_hi),
    };
    draw_axes(f.buffer_mut(), &axes);
}

/// What the axes of a chart need: the areas, the labels and the scales.
struct Axes<'a> {
    area: Rect,
    /// The plot.
    g: Rect,
    /// The width of the y labels.
    lw: u16,
    field: &'a Field,
    pts: &'a [(f64, f64)],
    target: Option<f64>,
    hi_t: String,
    lo_t: String,
    target_t: Option<String>,
    x: (f64, f64),
    y: (f64, f64),
}

/// Draws the y axis with its labels at the top, at the bottom and at the target, the current
/// value, the label of the target and the x axis with its ticks.
fn draw_axes(buf: &mut Buffer, a: &Axes<'_>) {
    let (g, area, lw) = (a.g, a.area, a.lw);
    let ((x0, x1), (y_lo, y_hi)) = (a.x, a.y);
    let right = area.right();
    let axis_y = g.bottom();
    let target = a.target;
    let ax = g.x - 1;
    for y in g.y..g.bottom() {
        put(buf, ax, y, "\u{2502}", dim(), right);
    }
    let row_y = |r: u16| g.bottom() - 1 - r;
    let mark = |buf: &mut Buffer, y: u16, text: &str, tick: &str| {
        let pad = " ".repeat(usize::from(lw).saturating_sub(cells(text)));
        put(buf, area.x, y, &format!("{pad}{text}"), dim(), right);
        put(buf, ax, y, tick, dim(), right);
    };
    mark(buf, g.y, &a.hi_t, "\u{2524}");
    if g.height > 1 {
        mark(buf, g.bottom() - 1, &a.lo_t, "\u{2524}");
    }
    let target_row = target.map(|t| row_y(plot_row(t, y_lo, y_hi, g.height)));
    if let (Some(y), Some(text)) = (target_row, &a.target_t) {
        mark(buf, y, text, "\u{253c}");
        let tx = right.saturating_sub(u(TARGET_LABEL.len()));
        // The dashes fill the empty cells of the row up to the label.
        for x in g.x..tx.saturating_sub(1) {
            if buf[(x, y)].symbol() == " " {
                put(buf, x, y, "\u{2504}", dim(), right);
            }
        }
        put(buf, tx.saturating_sub(1), y, " ", dim(), right);
        put(buf, tx, y, TARGET_LABEL, dim(), right);
    }
    // The current value next to the end of the line.
    let (xe, ye) = a.pts.last().copied().unwrap_or((x0, y_lo));
    let ex = g.x + plot_col(xe, x0, x1, g.width);
    let ey = row_y(plot_row(ye, y_lo, y_hi, g.height));
    let now = fmt_field(a.field, ye);
    let tx = right.saturating_sub(u(TARGET_LABEL.len()) + 1);
    let clear_of_target = target_row != Some(ey) || ex + 1 + u(cells(&now)) < tx;
    if clear_of_target {
        let tone = if target.is_some() {
            point_color(a.field, ye, a.pts.first().map_or(ye, |p| p.1), target)
        } else {
            Color::Reset
        };
        put(buf, ex + 1, ey, &format!(" {now}"), fg(tone), right);
    }
    // The x axis: the corner, the rule, ticks and `iter`.
    put(buf, ax, axis_y, "\u{2514}", dim(), right);
    for x in g.x..right {
        put(buf, x, axis_y, "\u{2500}", dim(), right);
    }
    let tick_w = g.width / 4;
    if tick_w >= 3 {
        for i in 0..4 {
            put(buf, g.x + i * tick_w, axis_y, "\u{252c}", dim(), right);
        }
    }
    let iter_x = right.saturating_sub(5);
    if iter_x > g.x + 1 {
        put(buf, iter_x, axis_y, " iter", dim(), right);
    }
}

// ---- the detail widget --------------------------------------------------------------------

/// The rows a detail widget needs to show all its bars: the title, a bar for each bin and the
/// legend line when the kind has one. 0 when the kind has no detail.
fn detail_rows(lv: &LoopView) -> u16 {
    let (_, _, legend) = lv.kind.detail.text();
    if lv.kind.detail == Detail::None {
        return 0;
    }
    let bins = lv
        .detail
        .as_ref()
        .map_or_else(|| detail_labels(lv).len(), |d| d.values.len());
    1 + u(bins) + u(usize::from(!legend.is_empty()))
}

/// The rows of the chart region: [`CHART_ROWS`], or more for a detail with many bins.
fn region_want(lv: &LoopView) -> u16 {
    CHART_ROWS.max(detail_rows(lv))
}

/// The labels of the bars: those of the newest detail, else those of the kind.
fn detail_labels(lv: &LoopView) -> Vec<String> {
    if let Some(d) = lv.detail.as_ref()
        && !d.labels.is_empty()
    {
        return d.labels.clone();
    }
    match lv.kind.detail {
        Detail::Histogram { labels, .. }
        | Detail::Bars {
            labels: Some(labels),
            ..
        } => labels.iter().map(|s| (*s).to_owned()).collect(),
        _ => Vec::new(),
    }
}

/// Draws the detail widget: the bold title, the dim subtitle after it, the bars and, when the
/// kind has one, the dim legend as the last line.
fn draw_detail(f: &mut Frame, area: Rect, lv: &LoopView) {
    let (title, subtitle, legend) = lv.kind.detail.text();
    let mut head = vec![Span::styled(title, bold())];
    if !subtitle.is_empty() {
        head.push(Span::styled(format!(" {subtitle}"), dim()));
    }
    f.render_widget(
        Paragraph::new(Line::from(head)),
        Rect::new(area.x, area.y, area.width, 1),
    );
    let legend_rows = u(usize::from(!legend.is_empty()));
    if legend_rows > 0 && area.height > 1 {
        f.render_widget(
            Paragraph::new(Span::styled(legend, dim())),
            Rect::new(area.x, area.bottom() - 1, area.width, 1),
        );
    }
    let Some(d) = lv.detail.as_ref() else {
        return;
    };
    let labels = detail_labels(lv);
    let room = usize::from(area.height.saturating_sub(1 + legend_rows));
    let bars: Vec<Bar<'_>> = d
        .values
        .iter()
        .enumerate()
        .take(room)
        .map(|(i, v)| {
            let name = labels.get(i).map_or("", String::as_str);
            // The value is clamped to the range of a bar.
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let n = v.max(0.0).round().min(1.0e12) as u64;
            Bar::default()
                .label(Line::from(format!("{name} ")))
                .value(n)
                .text_value(fmt_value(*v))
                .style(fg(Color::Blue))
        })
        .collect();
    if bars.is_empty() {
        return;
    }
    let body = Rect::new(area.x, area.y + 1, area.width, u(bars.len()));
    f.render_widget(
        BarChart::horizontal(bars)
            .bar_width(1)
            .bar_gap(0)
            .label_style(dim())
            .value_style(Style::default().add_modifier(Modifier::REVERSED)),
        body,
    );
}

// ---- the sparklines -----------------------------------------------------------------------

/// The newest `cells` values of the worse end of each bucket, as bars: the worse the value
/// the taller the bar. The tone of the value colours its bar.
fn spark_bars(lv: &LoopView, fi: usize, cells: usize) -> Vec<SparklineBar> {
    let field = &lv.kind.fields[fi];
    let up = field.good == Good::Up;
    let worse: Vec<f64> = lv.series[fi]
        .points()
        .iter()
        .map(|(_, lo, hi)| if up { *lo } else { *hi })
        .collect();
    let chunk = worse.len().div_ceil(cells.max(1)).max(1);
    let vals: Vec<f64> = worse
        .chunks(chunk)
        .map(|c| {
            c.iter().copied().fold(
                if up { f64::INFINITY } else { f64::NEG_INFINITY },
                if up { f64::min } else { f64::max },
            )
        })
        .collect();
    let lo = vals.iter().copied().fold(f64::INFINITY, f64::min);
    let hi = vals.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    vals.iter()
        .map(|&v| {
            let t = if hi - lo > 1e-12 {
                if up {
                    (hi - v) / (hi - lo)
                } else {
                    (v - lo) / (hi - lo)
                }
            } else {
                0.5
            };
            // `t` is in 0..=1.
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let h = 1 + (t.clamp(0.0, 1.0) * 7.0).round() as u64;
            let style = match value_tone(field, v) {
                Tone::Bad => fg(Color::Red),
                Tone::Good => fg(Color::Green),
                Tone::Neutral => dim(),
            };
            SparklineBar::from(h).style(Some(style))
        })
        .collect()
}

/// One row: `WNS ▇▆▅▄` for each headline field.
fn draw_sparks(f: &mut Frame, area: Rect, lv: &LoopView) {
    let fields = headline_fields(lv.kind);
    if fields.is_empty() || area.is_empty() {
        return;
    }
    let labels: Vec<String> = fields
        .iter()
        .map(|&i| lv.kind.fields[i].label.to_owned())
        .collect();
    let label_w: usize = labels.iter().map(|l| cells(l) + 1).sum();
    let gaps = 2 * (fields.len() - 1);
    let room = usize::from(area.width).saturating_sub(label_w + gaps);
    let each = (room / fields.len()).min(SPARK_COLS);
    if each == 0 {
        return;
    }
    let mut x = area.x;
    for (&fi, label) in fields.iter().zip(&labels) {
        let text = format!("{label} ");
        f.render_widget(
            Paragraph::new(Span::raw(text.clone())),
            Rect::new(x, area.y, u(cells(&text)), 1),
        );
        x += u(cells(&text));
        let bars = spark_bars(lv, fi, each);
        let w = u(bars.len().min(each));
        f.render_widget(
            Sparkline::default().data(bars).max(8),
            Rect::new(x, area.y, w, 1),
        );
        x += w + 2;
    }
}

// ---- the frame ----------------------------------------------------------------------------

/// The step in bold white, then dim `command · elapsed · N threads`.
fn title_spans(run: &RunView, now_ms: u64) -> Vec<Span<'static>> {
    let r = run.running;
    let mut rest = Vec::new();
    if r.command != r.step {
        rest.push(clean(&r.command));
    }
    rest.push(clock_text(now_ms.saturating_sub(r.began_ms)));
    if let Some(t) = run.threads {
        rest.push(format!("{t} threads"));
    }
    vec![
        Span::styled(clean(&r.step), bold().fg(Color::White)),
        Span::styled(format!(" {} ", rest.join(DOT)), dim()),
    ]
}

fn title_line(run: &RunView, now_ms: u64) -> Line<'static> {
    let mut spans = vec![Span::styled("\u{2500} ", dim())];
    spans.extend(title_spans(run, now_ms));
    Line::from(spans)
}

/// The rows the frame wants for `run` at `width` columns, the border included.
#[must_use]
pub fn frame_content_height(run: &RunView, width: u16) -> u16 {
    let lv = run.frame();
    let wide = lv.is_some() && width >= NARROW_COLS;
    let inner = width.saturating_sub(2);
    let work_w = if wide {
        inner * WORK_PERCENT / 100
    } else {
        inner
    };
    let work = u(work_rows(run, wide, wide || lv.is_none(), work_w, 0).len());
    let rows = match lv {
        Some(l) if wide => work.max(1 + u(want_body(l)) + 1 + region_want(l)),
        Some(l) => work + 1 + u(picks(l, 2, true).len()) + 1,
        None => work,
    };
    rows.saturating_add(2)
}

/// The rows of the frame on a screen of `screen_rows` rows: its content, at most a third of the
/// screen, at least 8 and at most 24 ([`frame_height`]).
#[cfg(test)]
#[must_use]
pub fn frame_rows(run: &RunView, width: u16, screen_rows: u16) -> u16 {
    frame_height(frame_content_height(run, width), screen_rows)
}

/// Like `frame_rows`, but never shorter than the content the step has asked for before, so a
/// phase that closes or a unit that ends does not move the frame. The floor is the content
/// height before the clamps of the screen.
#[must_use]
pub fn frame_rows_kept(run: &RunView, width: u16, screen_rows: u16) -> u16 {
    let want = frame_content_height(run, width).max(run.running.rows_floor.get());
    run.running.rows_floor.set(want);
    frame_height(want, screen_rows)
}

/// Draws the frame of the running step in `area`. An area under four rows or twelve columns
/// gets the rows without the box. Each row is cut at the right edge.
pub fn draw_frame(f: &mut Frame, area: Rect, run: &RunView, now_ms: u64, marker: Marker) {
    if area.is_empty() {
        return;
    }
    if area.height < MIN_FRAME_ROWS || area.width < MIN_FRAME_COLS {
        draw_bare(f, area, run, now_ms);
        return;
    }
    let title = clip_line(title_line(run, now_ms), usize::from(area.width) - 3);
    f.render_widget(
        Block::bordered()
            .border_type(BorderType::Rounded)
            .border_style(dim())
            .title(title),
        area,
    );
    let inner = Rect::new(area.x + 1, area.y + 1, area.width - 2, area.height - 2);
    match run.frame() {
        Some(lv) if area.width >= NARROW_COLS => draw_wide(f, area, inner, run, lv, now_ms, marker),
        lv => draw_single(f, inner, run, lv, now_ms),
    }
}

/// The rows without a box: the title, then the running part of the work column, cut to the
/// area. One row shows the running phase alone.
fn draw_bare(f: &mut Frame, area: Rect, run: &RunView, now_ms: u64) {
    let mut body = area;
    if area.height >= 2 {
        let line = clip_line(
            Line::from(title_spans(run, now_ms)),
            usize::from(area.width),
        );
        f.render_widget(
            Paragraph::new(line),
            Rect::new(area.x, area.y, area.width, 1),
        );
        body = Rect::new(area.x, area.y + 1, area.width, area.height - 1);
    }
    let rows = work_rows(run, false, false, area.width, now_ms).fit(usize::from(body.height));
    render_work(f, body, &rows, false);
}

/// The one-column frame: the work rows, then the table and the sparklines of the loop.
fn draw_single(f: &mut Frame, inner: Rect, run: &RunView, lv: Option<&LoopView>, now_ms: u64) {
    let content = Rect::new(
        inner.x + 1,
        inner.y,
        inner.width.saturating_sub(2),
        inner.height,
    );
    let h = content.height;
    let work = work_rows(run, false, lv.is_none(), content.width, now_ms);
    let Some(lv) = lv else {
        render_work(f, content, &work.fit(usize::from(h)), false);
        return;
    };
    let mut table_rows = 1 + u(picks(lv, 2, true).len());
    let mut spark = 1;
    let wlen = u(work.len());
    if wlen + table_rows + spark > h {
        spark = 0;
    }
    if wlen + table_rows + spark > h {
        table_rows = table_rows
            .min(2)
            .max(h.saturating_sub(wlen))
            .min(table_rows);
    }
    let work_h = h.saturating_sub(table_rows + spark);
    let rows = work.fit(usize::from(work_h));
    render_work(
        f,
        Rect::new(content.x, content.y, content.width, work_h),
        &rows,
        false,
    );
    let ty = content.y + u(rows.len());
    let table_h = table_rows.min(h.saturating_sub(u(rows.len())));
    if table_h >= 2 {
        let body = usize::from(table_h - 1);
        let p = picks(lv, body, true);
        f.render_widget(
            table_widget(lv, &p, content.width),
            Rect::new(content.x, ty, content.width, table_h),
        );
    }
    if spark > 0 && table_h > 0 {
        draw_sparks(f, Rect::new(content.x, ty + table_h, content.width, 1), lv);
    }
}

/// The two-column frame.
fn draw_wide(
    f: &mut Frame,
    area: Rect,
    inner: Rect,
    run: &RunView,
    lv: &LoopView,
    now_ms: u64,
    marker: Marker,
) {
    let work_w = inner.width * WORK_PERCENT / 100;
    let [work_col, sep, right] = Layout::horizontal([
        Constraint::Length(work_w),
        Constraint::Length(1),
        Constraint::Fill(1),
    ])
    .areas(inner);
    for y in sep.y..sep.bottom() {
        put(f.buffer_mut(), sep.x, y, "\u{2502}", dim(), sep.right());
    }
    put(
        f.buffer_mut(),
        sep.x,
        area.bottom() - 1,
        "\u{2534}",
        dim(),
        sep.right(),
    );
    let work_area = Rect::new(
        work_col.x + 1,
        work_col.y,
        work_col.width.saturating_sub(2),
        work_col.height,
    );
    let rows =
        work_rows(run, true, true, work_area.width, now_ms).fit(usize::from(work_area.height));
    render_work(f, work_area, &rows, true);

    let right = Rect::new(
        right.x + 1,
        right.y,
        right.width.saturating_sub(2),
        right.height,
    );
    let plan = plan_right(lv, right);
    let table_area = Rect::new(right.x, right.y, right.width, plan.table_h);
    let p = picks(lv, usize::from(plan.table_h).saturating_sub(1), false);
    f.render_widget(table_widget(lv, &p, right.width), table_area);
    let below = right.y + plan.table_h;
    if plan.chart_h == 0 {
        if plan.spark {
            draw_sparks(f, Rect::new(right.x, below, right.width, 1), lv);
        }
        return;
    }
    // The rule between the table and the chart region, joined to the frame.
    let rule_y = below;
    let edge = area.right() - 1;
    let buf = f.buffer_mut();
    put(buf, sep.x, rule_y, "\u{251c}", dim(), edge + 1);
    for x in sep.x + 1..edge {
        put(buf, x, rule_y, "\u{2500}", dim(), edge + 1);
    }
    put(buf, edge, rule_y, "\u{2524}", dim(), edge + 1);
    let region_y = rule_y + 1;
    let region_h = plan.chart_h;
    let chart_w = if plan.detail {
        u16::midpoint(right.width, 2) - 1
    } else {
        right.width
    };
    let chart_area = Rect::new(right.x, region_y, chart_w, region_h);
    draw_chart(f, chart_area, lv, marker);
    if plan.detail {
        let div_x = right.x + chart_w;
        let buf = f.buffer_mut();
        for y in region_y..region_y + region_h {
            put(buf, div_x, y, "\u{2502}", dim(), edge + 1);
        }
        put(buf, div_x, rule_y, "\u{252c}", dim(), edge + 1);
        put(buf, div_x, area.bottom() - 1, "\u{2534}", dim(), edge + 1);
        let detail = Rect::new(
            div_x + 2,
            region_y,
            (edge).saturating_sub(div_x + 3),
            region_h,
        );
        draw_detail(f, detail, lv);
    }
}

/// How the right column shares its rows: the table, the rule, the chart region.
struct Plan {
    table_h: u16,
    /// Rows of the chart region; 0 when the chart is left out.
    chart_h: u16,
    detail: bool,
    /// The sparkline row replaces the chart.
    spark: bool,
}

/// Shares the rows of `right`: the chart region keeps [`CHART_ROWS`] and the table gets the
/// rest; the room the table does not use goes to the chart. Short of rows the detail goes first,
/// then the chart (a row of sparklines under the table takes its place).
fn plan_right(lv: &LoopView, right: Rect) -> Plan {
    let want = 1 + u(want_body(lv));
    let h = right.height;
    let chart_ok = right.width >= MIN_CHART_COLS && h > MIN_TABLE_ROWS + 1 + CHART_ONLY_ROWS - 1;
    if !chart_ok {
        let spark = h > MIN_TABLE_ROWS;
        return Plan {
            table_h: if spark { h - 1 } else { h },
            chart_h: 0,
            detail: false,
            spark,
        };
    }
    let table_h = want.clamp(MIN_TABLE_ROWS, h - 1 - CHART_ONLY_ROWS);
    let mut chart_h = h - 1 - table_h;
    let want_region = region_want(lv);
    if chart_h < want_region && table_h > MIN_TABLE_ROWS {
        // Take the missing rows from the table, down to its least.
        let take = (want_region - chart_h).min(table_h - MIN_TABLE_ROWS);
        chart_h += take;
    }
    let table_h = h - 1 - chart_h;
    // The detail widget stays only when it can show all its bars.
    let detail = lv.kind.detail != Detail::None
        && chart_h >= detail_rows(lv)
        && right.width > MIN_CHART_COLS + MIN_DETAIL_COLS;
    Plan {
        table_h,
        chart_h,
        detail,
        spark: false,
    }
}

// ---- the tests ----------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use craft_api::command::{Command, CommandKind, CommandMeta, Registry as _, Stability};
    use craft_api::progress::{Cadence, Change, Stop, StopClass};
    use craft_kernel::Ctx;
    use ratatui::buffer::Buffer;
    use sc_app::stream::{SpanKind, StreamEvent};

    use super::*;
    use crate::tui::test_screen::{render, snap, text};

    const fn field(
        name: &'static str,
        label: &'static str,
        shown_unit: &'static str,
        good: Good,
        below: Option<f64>,
        decimals: u8,
    ) -> Field {
        Field {
            name,
            label,
            unit: shown_unit,
            shown_unit,
            scale: 1.0,
            good,
            bad_if_below: below,
            bad_if_above: None,
            decimals,
            change: Change::Absolute,
            group: None,
            final_table: true,
            sci: false,
        }
    }

    static FIELDS: [Field; 5] = [
        field("accepted", "accepted", "", Good::Neutral, None, 0),
        field("wns", "WNS", "ns", Good::Up, Some(0.0), 3),
        field("tns", "TNS", "ns", Good::Up, Some(0.0), 2),
        field("violators", "violators", "", Good::Down, None, 0),
        field("area", "area", "\u{b5}m\u{b2}", Good::Neutral, None, 0),
    ];
    /// The fields of `FIELDS` and the moves as a group, then a column of the live table only.
    const fn moves(name: &'static str) -> Field {
        Field {
            group: Some("moves"),
            ..field(name, name, "", Good::Neutral, None, 0)
        }
    }

    static MOVE_FIELDS: [Field; 9] = [
        field("accepted", "accepted", "", Good::Neutral, None, 0),
        field("wns", "WNS", "ns", Good::Up, Some(0.0), 3),
        field("tns", "TNS", "ns", Good::Up, Some(0.0), 2),
        field("violators", "violators", "", Good::Down, None, 0),
        field("area", "area", "\u{b5}m\u{b2}", Good::Neutral, None, 0),
        moves("resize"),
        moves("buffer"),
        moves("swap"),
        Field {
            final_table: false,
            ..field("step", "step", "", Good::Neutral, None, 3)
        },
    ];
    static MOVED: Kind = Kind {
        name: "test.moved",
        fields: &MOVE_FIELDS,
        headline: &["wns"],
        cadence: Cadence {
            every: 5,
            headline_change: None,
        },
        stops: &STOPS,
        detail: Detail::None,
        target: None,
    };
    static STOPS: [Stop; 2] = [
        Stop {
            code: "met",
            text: "reached the target",
            class: StopClass::Reached,
        },
        Stop {
            code: "stuck",
            text: "no accepted move in 3 iterations",
            class: StopClass::GaveUp,
        },
    ];
    static BINS: [&str; 5] = [
        "< \u{2212}0.2",
        "\u{2212}0.2",
        "\u{2212}0.1",
        "\u{2212}0.05",
        "> 0",
    ];
    static REPAIR: Kind = Kind {
        name: "test.repair",
        fields: &FIELDS,
        headline: &["wns", "tns"],
        cadence: Cadence {
            every: 5,
            headline_change: None,
        },
        stops: &STOPS,
        detail: Detail::Histogram {
            title: "slack",
            subtitle: "endpoints by WNS ns",
            legend: "",
            labels: &BINS,
        },
        target: Some(("wns", 0.0)),
    };
    static LEGEND_BARS: [&str; 2] = ["resize", "buffer"];
    static LEGENDED: Kind = Kind {
        name: "test.legend",
        fields: &FIELDS,
        headline: &["wns"],
        cadence: Cadence {
            every: 5,
            headline_change: None,
        },
        stops: &STOPS,
        detail: Detail::Bars {
            title: "moves",
            subtitle: "",
            legend: "per kind of move",
            labels: Some(&LEGEND_BARS),
        },
        target: None,
    };
    static MANY: Kind = Kind {
        name: "test.many",
        fields: &FIELDS,
        headline: &["wns"],
        cadence: Cadence {
            every: 5,
            headline_change: None,
        },
        stops: &STOPS,
        detail: Detail::Bars {
            title: "many",
            subtitle: "",
            legend: "",
            labels: None,
        },
        target: None,
    };
    static OUTER: Kind = Kind {
        name: "test.outer",
        fields: &FIELDS,
        headline: &["wns"],
        cadence: Cadence {
            every: 5,
            headline_change: None,
        },
        stops: &STOPS,
        detail: Detail::None,
        target: None,
    };

    struct Cmd;

    impl Command<Ctx> for Cmd {
        type Params = NoParams;
        type Output = ();

        fn meta(&self) -> CommandMeta {
            CommandMeta::new(
                "opt.timing_repair",
                "A test command.",
                CommandKind::Mutation,
                Stability::Experimental,
                &[],
                &[],
            )
            .with_stub_help()
            .with_phases(&["analyse", "resize & buffer", "recover area", "final"])
        }

        fn run(&self, _: &mut Ctx, _: NoParams) -> Result<(), craft_api::diag::Diagnostic> {
            Ok(())
        }
    }

    #[derive(serde::Deserialize, schemars::JsonSchema)]
    struct NoParams {}

    fn base() -> View {
        let mut reg = sc_app::Registry::new();
        reg.add(Box::new(Cmd));
        let mut v = View::new(&reg).with_kinds(&[&REPAIR, &OUTER, &LEGENDED, &MANY, &MOVED]);
        v.header("test", "run", 16);
        v.plan(9);
        v.live(
            &StreamEvent::StepBegin {
                step: "repair".into(),
                command: "opt.timing_repair".into(),
            },
            0,
        );
        v
    }

    fn phase_id(name: &str) -> u64 {
        name.bytes()
            .fold(7u64, |h, b| h.wrapping_mul(131).wrapping_add(u64::from(b)))
    }

    fn phase(v: &mut View, name: &str, begin: bool, t: u64) {
        let id = phase_id(name);
        let ev = if begin {
            StreamEvent::Open {
                step: "repair".into(),
                id,
                parent: None,
                span: SpanKind::Phase {
                    name: name.to_owned(),
                    unit: "endpoints".into(),
                    total: 0,
                },
            }
        } else {
            StreamEvent::Close {
                step: "repair".into(),
                id,
            }
        };
        v.live(&ev, t);
    }

    fn units(v: &mut View, phase: &str, names: &[String]) {
        for (i, name) in names.iter().enumerate() {
            v.live(
                &StreamEvent::Open {
                    step: "repair".into(),
                    id: 1_000 + i as u64,
                    parent: Some(phase_id(phase)),
                    span: SpanKind::Unit { key: name.clone() },
                },
                1_300,
            );
        }
    }

    fn row(v: &mut View, kind: &str, iter: u32, limit: u32, values: [f64; 5]) {
        v.live(
            &StreamEvent::Row {
                step: "repair".into(),
                kind: kind.into(),
                iter,
                limit: Some(limit),
                target: None,
                values: values.to_vec(),
                depth: 0,
            },
            1_000,
        );
    }

    const WNS: [f64; 11] = [
        -0.214, -0.150, -0.098, -0.080, -0.061, -0.052, -0.048, -0.045, -0.041, -0.038, -0.036,
    ];

    /// Timing repair of the second phase: one row per value of `wns`, 2 311 of 3 200 endpoints
    /// closed, a histogram, and two running units behind fourteen more.
    fn repairing_with(wns: &[f64]) -> View {
        let mut v = base();
        phase(&mut v, "analyse", true, 0);
        phase(&mut v, "analyse", false, 4_100);
        phase(&mut v, "resize & buffer", true, 4_100);
        for (i, w) in wns.iter().enumerate() {
            let it = u32::try_from(i).unwrap() + 1;
            let n = f64::from(it);
            row(
                &mut v,
                "test.repair",
                it,
                50,
                [
                    412.0 / n.sqrt(),
                    *w,
                    w * 180.0,
                    1204.0 / n.powi(2).max(1.0) + 49.0,
                    1_912_004.0 + n * 700.0,
                ],
            );
        }
        v.live(
            &StreamEvent::Detail {
                step: "repair".into(),
                kind: "test.repair".into(),
                iter: u32::try_from(wns.len()).unwrap(),
                labels: Vec::new(),
                values: vec![310.0, 180.0, 96.0, 40.0, 3.0],
            },
            1_100,
        );
        v.live(
            &StreamEvent::Count {
                span: None,
                step: "repair".into(),
                done: 2_311,
                total: 3_200,
            },
            1_200,
        );
        let mut names = vec![
            "cva6_core_wrap/i_cache_subsystem/i_dcache".to_owned(),
            "fpnew_top/i_fma/gen_lanes".to_owned(),
        ];
        names.extend((0..14).map(|i| format!("unit{i}")));
        units(&mut v, "resize & buffer", &names);
        v
    }

    fn repairing() -> View {
        repairing_with(&WNS)
    }

    /// The frame of `v` at `width` on a screen of `screen_rows`, at the height it asks for.
    fn drawn(v: &View, width: u16, screen_rows: u16, marker: Marker) -> Buffer {
        let run = RunView::of(v).unwrap();
        let area = Rect::new(0, 0, width, frame_rows(&run, width, screen_rows));
        render(area, |f| draw_frame(f, area, &run, 158_000, marker))
    }

    /// The cell where `needle` starts, in the first row that has it.
    fn find(buf: &Buffer, needle: &str) -> (u16, u16) {
        let first = needle.chars().next().unwrap();
        for y in 0..buf.area.height {
            let row: Vec<&str> = (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect();
            for x in 0..row.len() {
                let hit = needle
                    .chars()
                    .enumerate()
                    .all(|(i, c)| row.get(x + i).is_some_and(|s| s.starts_with(c)));
                if hit && row[x].starts_with(first) {
                    return (u16::try_from(x).unwrap(), y);
                }
            }
        }
        panic!("{needle:?} not on\n{}", text(buf));
    }

    fn style_of(buf: &Buffer, needle: &str) -> Style {
        buf[find(buf, needle)].style()
    }

    /// The colour of a style, `None` for the terminal default.
    fn color(style: Style) -> Option<Color> {
        style.fg.filter(|c| *c != Color::Reset)
    }

    #[test]
    fn frame_150_cols_repair() {
        let buf = drawn(&repairing(), 150, 45, Marker::Braille);
        snap("frame_150_cols_repair", &text(&buf));
    }

    /// A loop of the grouped kind: the third and the fourth row, the moves of the mockup.
    fn moving() -> View {
        let mut v = base();
        phase(&mut v, "resize & buffer", true, 4_100);
        let mut put = |iter: u32, values: [f64; 9]| {
            v.live(
                &StreamEvent::Row {
                    step: "repair".into(),
                    kind: "test.moved".into(),
                    iter,
                    limit: Some(50),
                    target: None,
                    values: values.to_vec(),
                    depth: 0,
                },
                1_000,
            );
        };
        put(
            1,
            [
                412.0,
                -0.214,
                -38.20,
                1204.0,
                1_912_004.0,
                301.0,
                104.0,
                7.0,
                0.012,
            ],
        );
        put(
            2,
            [
                188.0,
                -0.098,
                -6.41,
                310.0,
                1_916_115.0,
                52.0,
                19.0,
                0.0,
                0.010,
            ],
        );
        v
    }

    #[test]
    fn a_group_is_one_text_cell_in_the_live_table_when_it_fits() {
        let t = text(&drawn(&moving(), 240, 45, Marker::Braille));
        assert!(t.contains("moves"), "the group names its column\n{t}");
        assert!(
            t.contains("resize 52 \u{b7} buffer 19"),
            "zeros are left out\n{t}"
        );
        assert!(
            t.contains("resize 301 \u{b7} buffer 104 \u{b7} swap 7"),
            "the first row\n{t}"
        );
        assert!(
            t.contains("step"),
            "a live only column is in the live table\n{t}"
        );
        assert!(
            !t.contains("swap 0") && !t.contains("resize 0"),
            "no zero value\n{t}"
        );
    }

    #[test]
    fn a_group_that_does_not_fit_is_left_out_of_the_live_table() {
        let t = text(&drawn(&moving(), 150, 45, Marker::Braille));
        assert!(
            t.contains("area \u{b5}m\u{b2}"),
            "the number columns stay\n{t}"
        );
        assert!(
            !t.contains("moves") && !t.contains("resize 52"),
            "the group is left out\n{t}"
        );
    }

    #[test]
    fn frame_90_cols_folds() {
        let buf = drawn(&repairing(), 90, 45, Marker::Braille);
        snap("frame_90_cols_folds", &text(&buf));
    }

    #[test]
    fn frame_20_rows_drops_detail_then_chart() {
        let v = repairing();
        // A tall screen: the table, the chart and the detail widget.
        let tall = text(&drawn(&v, 150, 60, Marker::Braille));
        assert!(tall.contains("slack") && tall.contains(" iter"), "{tall}");
        // A third of 30 rows: the detail is left out, the chart stays.
        let mid = text(&drawn(&v, 150, 30, Marker::Braille));
        assert!(!mid.contains("slack"), "{mid}");
        assert!(mid.contains("\u{2514}") && mid.contains("target"), "{mid}");
        // 20 rows: eight rows of frame, no chart: a row of sparklines in its place.
        let short = drawn(&v, 150, 20, Marker::Braille);
        let t = text(&short);
        assert_eq!(t.lines().count(), 8, "{t}");
        assert!(!t.contains("\u{2514}") && !t.contains("slack"), "{t}");
        assert!(
            t.contains("WNS \u{2587}") || t.contains("WNS \u{2588}"),
            "sparklines\n{t}"
        );
        assert!(t.contains("resize & buffer"), "the work column stays\n{t}");
        assert!(t.contains("\u{2501}"), "the bar stays\n{t}");
        snap("frame_20_rows_drops_detail_then_chart", &t);
    }

    #[test]
    fn frame_80_cols_20_rows_does_not_panic() {
        let v = repairing();
        for (w, h) in [
            (80, 20),
            (100, 8),
            (150, 24),
            (20, 3),
            (12, 4),
            (1, 1),
            (300, 2),
            (100, 5),
            (100, 7),
            (99, 9),
        ] {
            let run = RunView::of(&v).unwrap();
            for marker in [Marker::Braille, Marker::HalfBlock] {
                let area = Rect::new(0, 0, w, h);
                let _ = render(area, |f| draw_frame(f, area, &run, 158_000, marker));
            }
        }
        let mut plain = base();
        phase(&mut plain, "analyse", true, 0);
        for (w, h) in [(80, 20), (10, 3), (150, 30), (0, 5), (5, 0)] {
            let run = RunView::of(&plain).unwrap().moving(Motion::Full);
            let area = Rect::new(0, 0, w, h);
            let _ = render(area, |f| draw_frame(f, area, &run, 9_000, Marker::Braille));
        }
    }

    #[test]
    fn halfblock_marker_without_braille() {
        let v = repairing();
        let braille = text(&drawn(&v, 150, 45, Marker::Braille));
        let half = text(&drawn(&v, 150, 45, Marker::HalfBlock));
        let is_braille = |c: char| ('\u{2800}'..='\u{28ff}').contains(&c);
        assert!(braille.chars().any(is_braille), "{braille}");
        assert!(!half.chars().any(is_braille), "{half}");
        assert!(
            half.chars()
                .any(|c| matches!(c, '\u{2580}' | '\u{2584}' | '\u{2588}')),
            "{half}"
        );
        assert_eq!(marker_for_term(Some("linux")), Marker::HalfBlock);
        assert_eq!(marker_for_term(Some("dumb")), Marker::HalfBlock);
        assert_eq!(marker_for_term(Some("xterm-256color")), Marker::Braille);
        assert_eq!(marker_for_term(None), Marker::Braille);
    }

    #[test]
    fn running_names_are_cut_in_the_middle() {
        let t = text(&drawn(&repairing(), 90, 45, Marker::Braille));
        let line = t.lines().find(|l| l.contains("running")).unwrap_or("");
        assert!(line.contains("\u{2026}/i_dcache"), "the leaf stays\n{t}");
        assert!(line.contains("cva6_"), "the start stays\n{t}");
        assert!(
            !line.contains("i_cache_subsystem"),
            "the middle is cut\n{t}"
        );
        assert!(line.contains("\u{2026}/gen_lanes"), "{t}");
        assert!(line.contains(" +13"), "the rest is counted\n{t}");
        // The wide work column is narrower, so it cuts more.
        let wide = text(&drawn(&repairing(), 150, 45, Marker::Braille));
        let wline = wide.lines().find(|l| l.contains("running")).unwrap_or("");
        assert!(wline.contains('\u{2026}'), "{wide}");
    }

    #[test]
    fn the_title_has_step_command_elapsed_and_threads() {
        let buf = drawn(&repairing(), 150, 45, Marker::Braille);
        let t = text(&buf);
        let top = t.lines().next().unwrap();
        assert!(
            top.starts_with(
                "\u{256d}\u{2500} repair opt.timing_repair \u{b7} 2:38 \u{b7} 16 threads \u{2500}"
            ),
            "{top}"
        );
        assert!(top.ends_with('\u{256e}'), "{top}");
        let name = style_of(&buf, "repair");
        assert!(name.add_modifier.contains(Modifier::BOLD) && name.fg == Some(Color::White));
        assert!(
            style_of(&buf, "opt.timing")
                .add_modifier
                .contains(Modifier::DIM)
        );
        assert_eq!(
            buf[(0, 0)].style().add_modifier,
            Modifier::DIM,
            "dim border"
        );
        // No keys, memory or CPU figures.
        for word in ["MB", "GB", "CPU", "RSS", "Esc", "Ctrl"] {
            assert!(!t.contains(word), "{word} in\n{t}");
        }
    }

    #[test]
    fn the_phase_tree_marks_done_running_and_to_come() {
        let buf = drawn(&repairing(), 150, 45, Marker::Braille);
        let done = style_of(&buf, "\u{2713}");
        assert_eq!(done.fg, Some(Color::Green));
        let dot = style_of(&buf, "\u{2022}");
        assert_eq!(dot.fg, Some(Color::Yellow));
        assert!(
            style_of(&buf, "resize & buffer")
                .add_modifier
                .contains(Modifier::BOLD)
        );
        assert!(
            !style_of(&buf, "4.1 s").add_modifier.contains(Modifier::DIM),
            "the time of a done phase is plain"
        );
        let pending = style_of(&buf, "recover area");
        assert!(pending.add_modifier.contains(Modifier::DIM));
        let t = text(&buf);
        assert!(
            t.contains("\u{b7} recover area") && t.contains("\u{b7} final"),
            "{t}"
        );
        assert!(
            t.contains("2:33"),
            "the running phase counts from its begin\n{t}"
        );
    }

    #[test]
    fn the_gauge_counts_iterations_and_names_the_stop() {
        let buf = drawn(&repairing(), 150, 45, Marker::Braille);
        let t = text(&buf);
        assert!(
            t.contains("iter 11 of \u{2264} 50 \u{b7} stops at WNS 0.000"),
            "{t}"
        );
        assert!(t.contains("2 311 / 3 200 endpoints"), "{t}");
        // 11 of 50 iterations: the first cells are blue, the rest dim.
        let (x, y) = find(&buf, "\u{2501}");
        assert_eq!(buf[(x, y)].style().fg, Some(Color::Blue));
        let last = (x..150)
            .take_while(|c| buf[(*c, y)].symbol() == "\u{2501}")
            .last()
            .unwrap();
        assert!(
            buf[(last, y)].style().add_modifier.contains(Modifier::DIM),
            "the rest is dim"
        );
        assert_ne!(buf[(last, y)].style().fg, Some(Color::Blue));
    }

    #[test]
    fn the_table_has_a_dim_first_row_and_a_bold_newest_row() {
        let buf = drawn(&repairing(), 150, 45, Marker::Braille);
        let t = text(&buf);
        assert!(
            t.contains("WNS ns") && t.contains("area \u{b5}m\u{b2}"),
            "units in the header\n{t}"
        );
        assert!(t.contains("\u{b7}\u{b7}\u{b7}"), "skipped rows\n{t}");
        // Row `1` is the baseline.
        let (_, y1) = find(&buf, "\u{2212}0.214");
        assert!(
            buf[find(&buf, "\u{2212}0.214")]
                .style()
                .add_modifier
                .contains(Modifier::DIM)
        );
        assert!(
            !text(&buf)
                .lines()
                .nth(usize::from(y1))
                .unwrap()
                .contains('\u{25b2}'),
            "no delta on the baseline"
        );
        // The newest row is bold, the one before it is not.
        let newest = find(&buf, "\u{2212}0.036");
        assert!(buf[newest].style().add_modifier.contains(Modifier::BOLD));
        let before = find(&buf, "\u{2212}0.038");
        assert!(!buf[before].style().add_modifier.contains(Modifier::BOLD));
        let header = buf[find(&buf, "WNS ns")].style();
        assert!(header.add_modifier.contains(Modifier::BOLD));
        assert_eq!(header.fg, Some(Color::Gray));
    }

    #[test]
    fn deltas_follow_the_direction_and_the_tone() {
        let buf = drawn(&repairing(), 150, 45, Marker::Braille);
        // WNS rose (good, green), violators fell (good, green), accepted fell (no direction,
        // dim), area rose (a cost, dim).
        let wns = style_of(&buf, "\u{25b2}0.002");
        assert_eq!(wns.fg, Some(Color::Green));
        let viol = style_of(&buf, "\u{25bc}2");
        assert_eq!(viol.fg, Some(Color::Green));
        let acc = style_of(&buf, "\u{25bc}6");
        assert!(
            acc.add_modifier.contains(Modifier::DIM) && color(acc).is_none(),
            "{acc:?}"
        );
        let area = style_of(&buf, "\u{25b2}700");
        assert!(
            area.add_modifier.contains(Modifier::DIM) && color(area).is_none(),
            "{area:?}"
        );
        // A slack that falls is bad news: red.
        let v = repairing_with(&[-0.1, -0.2]);
        let bad = text(&drawn(&v, 150, 45, Marker::Braille));
        assert!(bad.contains("\u{25bc}0.100"), "{bad}");
        let buf = drawn(&v, 150, 45, Marker::Braille);
        assert_eq!(style_of(&buf, "\u{25bc}0.100").fg, Some(Color::Red));
    }

    #[test]
    fn values_are_coloured_by_their_threshold() {
        let buf = drawn(&repairing(), 150, 45, Marker::Braille);
        // A slack below zero is red; a count has no threshold.
        assert_eq!(style_of(&buf, "\u{2212}0.036").fg, Some(Color::Red));
        assert_eq!(style_of(&buf, "\u{2212}0.038").fg, Some(Color::Red));
        assert_eq!(color(style_of(&buf, "1 919 704")), None);
        // A slack of zero or more is green.
        let ok = drawn(&repairing_with(&[-0.1, 0.02]), 150, 45, Marker::Braille);
        assert_eq!(style_of(&ok, "0.020").fg, Some(Color::Green));
    }

    #[test]
    fn a_value_that_is_not_finite_is_a_dash() {
        let mut v = base();
        phase(&mut v, "analyse", true, 0);
        row(&mut v, "test.repair", 1, 50, [1.0, f64::NAN, 2.0, 3.0, 4.0]);
        row(&mut v, "test.repair", 2, 50, [1.0, -0.5, 2.0, 3.0, 4.0]);
        let t = text(&drawn(&v, 150, 45, Marker::Braille));
        assert!(t.contains('\u{2014}'), "{t}");
        assert!(!t.contains("NaN") && !t.contains("nan"), "{t}");
    }

    #[test]
    fn the_chart_has_the_target_the_labels_and_the_tone_of_the_line() {
        let buf = drawn(&repairing(), 150, 45, Marker::Braille);
        let t = text(&buf);
        assert!(t.contains("0.000\u{253c}"), "y label at the target\n{t}");
        assert!(
            t.contains("\u{2212}0.214\u{2524}"),
            "y label at the low end\n{t}"
        );
        assert!(t.contains("target"), "{t}");
        assert!(t.contains("\u{2212}0.036"), "the current value\n{t}");
        assert!(
            t.contains("\u{252c}") && t.contains(" iter"),
            "ticks and the axis name\n{t}"
        );
        let title = style_of(&buf, "WNS ns");
        assert!(
            buf[find(&buf, "WNS ns")]
                .style()
                .add_modifier
                .contains(Modifier::BOLD)
                || title.fg.is_some()
        );
        // The series climbs from red toward the target; the dashed line is dim.
        let colors: Vec<Option<Color>> = (0..buf.area.height)
            .flat_map(|y| (52..100).map(move |x| (x, y)))
            .filter(|p| {
                ('\u{2800}'..='\u{28ff}').contains(&buf[*p].symbol().chars().next().unwrap_or(' '))
            })
            .map(|p| buf[p].style().fg)
            .collect();
        assert!(colors.contains(&Some(Color::Red)), "{colors:?}");
        assert!(
            colors.contains(&Some(Color::Yellow)) || colors.contains(&Some(Color::Green)),
            "{colors:?}"
        );
    }

    #[test]
    fn the_detail_widget_draws_bars_with_the_labels_of_the_kind() {
        let buf = drawn(&repairing(), 150, 45, Marker::Braille);
        let t = text(&buf);
        assert!(t.contains("slack endpoints by WNS ns"), "{t}");
        for label in ["< \u{2212}0.2", "\u{2212}0.05", "> 0"] {
            assert!(t.contains(label), "{label}\n{t}");
        }
        assert!(t.contains("310") && t.contains('\u{2588}'), "{t}");
        // The longest bar belongs to the largest value.
        let bar = |label: &str| {
            let line = t.lines().find(|l| l.contains(label)).unwrap();
            line.chars().filter(|c| *c == '\u{2588}').count()
        };
        assert!(
            bar("< \u{2212}0.2") > bar("\u{2212}0.05") && bar("\u{2212}0.05") > bar("> 0"),
            "{t}"
        );
    }

    #[test]
    fn the_frame_is_joined_with_t_pieces() {
        let t = text(&drawn(&repairing(), 150, 45, Marker::Braille));
        let rows: Vec<&str> = t.lines().collect();
        let rule = rows.iter().find(|r| r.contains('\u{251c}')).unwrap();
        assert!(
            rule.contains('\u{252c}') && rule.ends_with('\u{2524}'),
            "{t}"
        );
        let bottom = rows.last().unwrap();
        assert!(
            bottom.starts_with('\u{2570}') && bottom.ends_with('\u{256f}'),
            "{t}"
        );
        assert_eq!(bottom.matches('\u{2534}').count(), 2, "{t}");
        let sep = rows[1].chars().position(|c| c == '\u{2502}').unwrap();
        assert_eq!(rows[1].chars().nth(sep), Some('\u{2502}'));
        let work = 148 * 35 / 100;
        assert_eq!(
            rows[1]
                .chars()
                .enumerate()
                .filter(|(_, c)| *c == '\u{2502}')
                .nth(1)
                .unwrap()
                .0,
            work + 1,
            "work column is 35 %"
        );
    }

    #[test]
    fn narrow_has_sparklines_and_no_chart_or_detail() {
        let buf = drawn(&repairing(), 90, 45, Marker::Braille);
        let t = text(&buf);
        assert!(
            !t.contains("slack") && !t.contains("target") && !t.contains("\u{2514}"),
            "{t}"
        );
        assert!(
            t.contains("WNS \u{2588}") && t.contains("TNS \u{2588}"),
            "{t}"
        );
        assert!(
            !t.contains("\u{b7}\u{b7}\u{b7}"),
            "first and newest row only\n{t}"
        );
        let body = t
            .lines()
            .filter(|l| l.contains("412") || l.contains("124"))
            .count();
        assert_eq!(body, 2, "{t}");
        // Bad values are red, a good last one is green.
        let (wns_x, y) = find(&buf, "WNS \u{2588}");
        assert_eq!(buf[(wns_x + 4, y)].style().fg, Some(Color::Red));
        let ok = drawn(
            &repairing_with(&[-0.2, -0.1, 0.01]),
            90,
            45,
            Marker::Braille,
        );
        let (x, y) = find(&ok, "WNS \u{2588}");
        let row: String = (x..90).map(|c| ok[(c, y)].symbol().to_owned()).collect();
        let n = row
            .trim_start_matches("WNS ")
            .chars()
            .take_while(|c| ('\u{2581}'..='\u{2588}').contains(c))
            .count();
        assert_eq!(n, 3, "{row}");
        assert_eq!(
            ok[(x + 4 + 2, y)].style().fg,
            Some(Color::Green),
            "the last cell is green when good"
        );
        assert_eq!(ok[(x + 4, y)].style().fg, Some(Color::Red));
    }

    #[test]
    fn the_loop_opened_last_owns_the_frame_and_the_other_is_one_line() {
        let mut v = repairing();
        row(&mut v, "test.outer", 3, 8, [1.0, 2.0, 3.0, 4.0, 5.0]);
        // The outer loop opened last here, so it owns the frame: the table shows its row.
        let t = text(&drawn(&v, 150, 45, Marker::Braille));
        assert!(
            t.contains("in test.repair iter 11 of \u{2264} 50"),
            "the other loop is a line\n{t}"
        );
        assert!(!t.contains("in test.outer"), "{t}");
        assert!(!t.contains("slack"), "the outer kind has no detail\n{t}");
        // Stopping it hands the frame back.
        v.live(
            &StreamEvent::Stop {
                step: "repair".into(),
                kind: "test.outer".into(),
                code: "met".into(),
                depth: 0,
            },
            2_000,
        );
        let t = text(&drawn(&v, 150, 45, Marker::Braille));
        assert!(t.contains("slack"), "{t}");
        assert!(!t.contains("in test."), "{t}");
    }

    #[test]
    fn without_a_loop_the_frame_is_the_work_column() {
        let mut v = base();
        phase(&mut v, "analyse", true, 0);
        v.live(
            &StreamEvent::Count {
                span: None,
                step: "repair".into(),
                done: 5,
                total: 10,
            },
            100,
        );
        let t = text(&drawn(&v, 150, 45, Marker::Braille));
        assert!(
            t.contains("5 / 10 endpoints") && t.contains("analyse"),
            "{t}"
        );
        assert!(!t.contains("iter"), "{t}");
        assert_eq!(t.lines().count(), 8, "the least frame\n{t}");
    }

    #[test]
    fn motion_blinks_and_reduced_motion_is_still() {
        let v = repairing();
        let at = |t, motion| {
            let run = RunView::of(&v).unwrap().moving(motion);
            let area = Rect::new(0, 0, 150, 12);
            render(area, |f| draw_frame(f, area, &run, t, Marker::Braille))
        };
        let dot = |b: &Buffer| {
            let p = find(b, "\u{2022}");
            (b[p].symbol().to_owned(), b[p].style())
        };
        let still = at(158_000, Motion::Reduced);
        assert_eq!(dot(&still), dot(&at(158_700, Motion::Reduced)));
        assert_eq!(dot(&still).1.fg, Some(Color::Yellow));
        let a = at(158_000, Motion::Full);
        let b = at(158_700, Motion::Full);
        assert_ne!(text(&a), text(&b), "the dot blinks");
    }

    #[test]
    fn a_short_area_gets_rows_without_a_box() {
        let v = repairing();
        let run = RunView::of(&v).unwrap();
        let area = Rect::new(0, 0, 60, 3);
        let t = text(&render(area, |f| {
            draw_frame(f, area, &run, 158_000, Marker::Braille);
        }));
        assert!(t.starts_with("repair opt.timing_repair"), "{t}");
        assert!(
            t.contains("resize & buffer"),
            "the running phase stays\n{t}"
        );
        assert!(!t.contains('\u{256d}'), "{t}");
        let area = Rect::new(0, 0, 60, 1);
        let t = text(&render(area, |f| {
            draw_frame(f, area, &run, 158_000, Marker::Braille);
        }));
        assert!(t.contains("resize & buffer"), "{t}");
    }

    fn span_event(open: bool, id: u64, parent: Option<u64>, name: &str) -> StreamEvent {
        if open {
            StreamEvent::Open {
                step: "repair".into(),
                id,
                parent,
                span: SpanKind::Phase {
                    name: name.to_owned(),
                    unit: "endpoints".into(),
                    total: 0,
                },
            }
        } else {
            StreamEvent::Close {
                step: "repair".into(),
                id,
            }
        }
    }

    /// `repair` stays open; its child `update` opens and closes 100 times, 10 ms each.
    fn many_updates() -> View {
        let mut v = base();
        v.live(&span_event(true, 4, None, "repair"), 0);
        for i in 0..100u64 {
            v.live(&span_event(true, 5, Some(4), "update"), 1_000 + 20 * i);
            v.live(&span_event(false, 5, None, ""), 1_010 + 20 * i);
        }
        v.live(&span_event(true, 6, Some(4), "later"), 3_100);
        v.live(&span_event(true, 5, Some(4), "update"), 3_200);
        v.live(&span_event(false, 5, None, ""), 3_210);
        v
    }

    #[test]
    fn a_phase_run_many_times_keeps_one_line_with_its_count_and_summed_time() {
        let v = many_updates();
        let paths: Vec<Vec<String>> = v
            .running()
            .unwrap()
            .phases
            .iter()
            .map(|p| p.path.clone())
            .collect();
        let name = |a: &str| a.to_owned();
        assert_eq!(
            paths,
            [
                vec![name("repair")],
                vec![name("repair"), name("update")],
                vec![name("repair"), name("later")],
                vec![name("analyse")],
                vec![name("resize & buffer")],
                vec![name("recover area")],
                vec![name("final")],
            ],
            "a re-open keeps the slot of the first one"
        );
        let t = text(&drawn(&v, 90, 60, Marker::Braille));
        assert_eq!(t.matches("update").count(), 1, "{t}");
        assert!(t.contains("\u{2713} update \u{d7}101"), "{t}");
        let line = t.lines().find(|l| l.contains("update")).unwrap_or_default();
        assert!(
            line.contains("1.0 s"),
            "the summed time on the line of the phase: {t}"
        );
    }

    #[test]
    fn a_reopened_phase_is_running_in_place_and_counts_its_open_run() {
        let mut v = many_updates();
        v.live(&span_event(true, 5, Some(4), "update"), 4_000);
        let t = text(&drawn(&v, 90, 60, Marker::Braille));
        assert_eq!(t.matches("update").count(), 1, "{t}");
        assert!(t.contains("\u{2022} update \u{d7}102"), "{t}");
    }

    #[test]
    fn the_height_of_a_step_does_not_drop_between_two_frames() {
        use crate::tui::draw::live_height;
        let mut v = base();
        phase(&mut v, "analyse", true, 0);
        phase(&mut v, "analyse", false, 100);
        phase(&mut v, "resize & buffer", true, 100);
        let names: Vec<String> = (0..4).map(|i| format!("u{i}")).collect();
        for i in 0..6 {
            let id = 50 + i;
            v.live(
                &span_event(
                    true,
                    id,
                    Some(phase_id("resize & buffer")),
                    &format!("c{i}"),
                ),
                150,
            );
            v.live(&span_event(false, id, None, ""), 160);
        }
        units(&mut v, "resize & buffer", &names);
        let high = live_height(&v, 150, 200);
        for i in 0..4 {
            v.live(
                &StreamEvent::Close {
                    step: "repair".into(),
                    id: 1_000 + i,
                },
                1_400,
            );
        }
        let bare = frame_rows(&RunView::of(&v).unwrap(), 150, 200);
        assert!(
            bare < high,
            "the units made the frame taller: {bare} {high}"
        );
        assert_eq!(live_height(&v, 150, 200), high, "it does not shrink");
    }

    #[test]
    fn the_height_follows_the_content_between_8_and_24() {
        let run_v = repairing();
        let run = RunView::of(&run_v).unwrap();
        assert_eq!(frame_rows(&run, 150, 30), 10, "a third of the screen");
        assert_eq!(frame_rows(&run, 150, 200), 18, "the content");
        assert_eq!(frame_rows(&run, 150, 9), 8, "8 wins on a small screen");
        let mut plain = base();
        phase(&mut plain, "analyse", true, 0);
        let run = RunView::of(&plain).unwrap();
        assert_eq!(frame_rows(&run, 150, 60), 8);
    }

    /// The repair loop with rows that carry the target of their run, -0.020 in place of the
    /// 0.000 of the kind.
    fn repairing_to(goal: f64) -> View {
        let mut v = base();
        phase(&mut v, "resize & buffer", true, 4_100);
        for (i, w) in WNS.iter().enumerate() {
            let it = u32::try_from(i).unwrap() + 1;
            let n = f64::from(it);
            v.live(
                &StreamEvent::Row {
                    step: "repair".into(),
                    kind: "test.repair".into(),
                    iter: it,
                    limit: Some(50),
                    target: Some(goal),
                    values: vec![
                        412.0 / n.sqrt(),
                        *w,
                        w * 180.0,
                        1204.0 / n.powi(2).max(1.0) + 49.0,
                        1_912_004.0 + n * 700.0,
                    ],
                    depth: 0,
                },
                1_000,
            );
        }
        v
    }

    #[test]
    fn the_target_of_the_run_is_in_the_status_the_gauge_and_the_chart() {
        // The row carries the target in the stored unit of the field (ns here).
        let v = repairing_to(-0.02);
        assert_eq!(
            RunView::of(&v).unwrap().headline().as_deref(),
            Some("WNS \u{2212}0.036 \u{2192} \u{2212}0.020")
        );
        let buf = drawn(&v, 150, 45, Marker::Braille);
        let t = text(&buf);
        assert!(
            t.contains("iter 11 of \u{2264} 50 \u{b7} stops at WNS \u{2212}0.020"),
            "{t}"
        );
        assert!(
            t.contains("\u{2212}0.020\u{253c}\u{2504}\u{2504}"),
            "the dashed line is at the target of the run\n{t}"
        );
        assert!(!t.contains("0.000\u{253c}"), "{t}");
        // The same rows with no target read the kind's: 0.000.
        let t = text(&drawn(&repairing(), 150, 45, Marker::Braille));
        assert!(t.contains("stops at WNS 0.000"), "{t}");
    }

    #[test]
    fn a_value_past_the_target_of_the_run_is_bad_in_the_table() {
        let mut v = base();
        phase(&mut v, "resize & buffer", true, 4_100);
        // `test.repair` has a target on WNS, which is good when it is up: a value below the
        // target of the run is bad.
        for (it, w) in [(1_u32, -30.0), (2, -10.0)] {
            v.live(
                &StreamEvent::Row {
                    step: "repair".into(),
                    kind: "test.repair".into(),
                    iter: it,
                    limit: Some(50),
                    target: Some(-20.0),
                    values: vec![1.0, w, 0.0, 1.0, 1.0],
                    depth: 0,
                },
                1_000,
            );
        }
        let run = RunView::of(&v).unwrap();
        let lv = run.frame().unwrap();
        let k = lv.kind;
        let cells = cells_of(k, lv.target(), &lv.newest[0], None, false);
        assert_eq!(cells[1].tone, Tone::Bad, "-30 is below the target -20");
        let cells = cells_of(k, lv.target(), &lv.newest[1], None, false);
        assert_eq!(cells[1].tone, Tone::Good, "-10 is above it");
    }

    #[test]
    fn the_status_headline_shows_the_value_and_the_target() {
        let v = repairing();
        assert_eq!(
            RunView::of(&v).unwrap().headline().as_deref(),
            Some("WNS \u{2212}0.036 \u{2192} 0.000")
        );
        let mut plain = base();
        phase(&mut plain, "analyse", true, 0);
        assert_eq!(RunView::of(&plain).unwrap().headline(), None);
    }

    #[test]
    fn the_status_line_has_the_headline_and_the_bad_events() {
        use crate::tui::draw::draw_status;
        let mut v = repairing();
        let line = |v: &View, w: u16| {
            let area = Rect::new(0, 0, w, 1);
            text(&render(area, |f| draw_status(f, area, v, 158_000)))
        };
        assert_eq!(
            line(&v, 120),
            "1/9 repair \u{b7} 2:38 \u{b7} WNS \u{2212}0.036 \u{2192} 0.000 \u{b7} \u{26a0} 0 \u{b7} \u{2717} 0\n"
        );
        v.set_bad_events(3);
        let shown = line(&v, 120);
        assert!(
            shown.contains("3 bad events") && shown.contains("\u{2192} 0.000"),
            "{shown}"
        );
        // Too narrow for the headline: it goes, the step and the counts stay.
        let narrow = line(&v, 40);
        assert!(
            !narrow.contains("WNS") && narrow.contains("1/9 repair"),
            "{narrow}"
        );
    }

    #[test]
    fn skipped_rows_and_the_unit_of_the_table_are_dim() {
        let buf = drawn(&repairing(), 150, 45, Marker::Braille);
        assert!(
            style_of(&buf, "\u{b7}\u{b7}\u{b7}")
                .add_modifier
                .contains(Modifier::DIM)
        );
        assert!(
            !style_of(&buf, "iter 11 of")
                .add_modifier
                .contains(Modifier::DIM),
            "the iteration itself is plain"
        );
        assert!(
            style_of(&buf, "of \u{2264} 50")
                .add_modifier
                .contains(Modifier::DIM)
        );
        assert!(
            style_of(&buf, "stops at")
                .add_modifier
                .contains(Modifier::DIM)
        );
        assert_eq!(
            style_of(&buf, "cva6").fg,
            Some(Color::Cyan),
            "running names are cyan"
        );
        assert!(style_of(&buf, "+14").add_modifier.contains(Modifier::DIM));
    }

    #[test]
    fn the_target_row_is_a_dashed_line() {
        let buf = drawn(&repairing(), 150, 45, Marker::Braille);
        let t = text(&buf);
        assert!(t.contains("0.000\u{253c}\u{2504}\u{2504}\u{2504}"), "{t}");
        assert!(
            t.contains("\u{2504} target"),
            "the dashes run to the label\n{t}"
        );
        assert!(
            style_of(&buf, "\u{2504}")
                .add_modifier
                .contains(Modifier::DIM)
        );
        // The series and the current value stay.
        assert!(t.contains("\u{2212}0.036"), "{t}");
    }

    #[test]
    fn the_detail_has_title_subtitle_and_legend() {
        let buf = drawn(&repairing(), 150, 45, Marker::Braille);
        assert!(
            style_of(&buf, "slack")
                .add_modifier
                .contains(Modifier::BOLD)
        );
        let sub = style_of(&buf, "endpoints by WNS ns");
        assert!(sub.add_modifier.contains(Modifier::DIM));
        let t = text(&buf);
        assert!(t.contains("\u{2212}0.05"), "labels use the true minus\n{t}");
        // A kind with a legend: the legend is the last line of the widget, dim.
        let mut v = base();
        phase(&mut v, "analyse", true, 0);
        row(&mut v, "test.legend", 1, 5, [1.0; 5]);
        v.live(
            &StreamEvent::Detail {
                step: "repair".into(),
                kind: "test.legend".into(),
                iter: 1,
                labels: Vec::new(),
                values: vec![3.0, 2.0],
            },
            10,
        );
        let buf = drawn(&v, 150, 45, Marker::Braille);
        let t = text(&buf);
        assert!(
            t.contains("moves") && t.contains("resize") && t.contains("buffer"),
            "{t}"
        );
        let legend = find(&buf, "per kind of move");
        assert!(buf[legend].style().add_modifier.contains(Modifier::DIM));
        assert!(legend.1 > find(&buf, "buffer").1, "under the bars\n{t}");
    }

    #[test]
    fn the_detail_stays_only_with_all_its_bins() {
        let mut v = base();
        phase(&mut v, "analyse", true, 0);
        for i in 1..=6 {
            row(&mut v, "test.many", i, 20, [1.0, -0.5, 1.0, 1.0, 1.0]);
        }
        v.live(
            &StreamEvent::Detail {
                step: "repair".into(),
                kind: "test.many".into(),
                iter: 6,
                labels: (0..8).map(|i| format!("bin{i}")).collect(),
                values: (0..8).map(f64::from).collect(),
            },
            10,
        );
        // Room for the chart and eight bars: all of them, with the last bin.
        let tall = text(&drawn(&v, 150, 90, Marker::Braille));
        assert!(tall.contains("many") && tall.contains("bin7"), "{tall}");
        // A third of 30 rows leaves the chart six rows: the detail goes whole, not cut.
        let short = text(&drawn(&v, 150, 36, Marker::Braille));
        assert!(
            !short.contains("many") && !short.contains("bin0"),
            "{short}"
        );
        assert!(
            short.contains("target") || short.contains("\u{2514}"),
            "the chart stays\n{short}"
        );
    }

    #[test]
    fn a_step_without_a_loop_keeps_the_phase_tree() {
        let mut v = base();
        phase(&mut v, "analyse", true, 0);
        phase(&mut v, "analyse", false, 4_100);
        phase(&mut v, "resize & buffer", true, 4_100);
        for w in [150, 90] {
            let t = text(&drawn(&v, w, 45, Marker::Braille));
            assert!(t.contains("\u{2713} analyse"), "{t}");
            assert!(t.contains("\u{2022} resize & buffer"), "{t}");
            assert!(
                t.contains("\u{b7} recover area") && t.contains("\u{b7} final"),
                "{t}"
            );
        }
    }

    #[test]
    fn labels_that_are_not_part_of_the_data_are_plain() {
        let buf = drawn(&repairing(), 90, 45, Marker::Braille);
        let (x, y) = find(&buf, "WNS \u{2588}");
        assert!(
            !buf[(x, y)].style().add_modifier.contains(Modifier::DIM),
            "sparkline label"
        );
        let wide = drawn(&repairing(), 150, 45, Marker::Braille);
        let t = text(&wide);
        let rule = t.lines().position(|l| l.contains('\u{251c}')).unwrap();
        let title: String = t
            .lines()
            .nth(rule + 1)
            .unwrap()
            .chars()
            .skip(52)
            .take(48)
            .collect();
        assert!(
            title.contains("WNS") && !title.contains("ns"),
            "the chart title is the field name\n{title}"
        );
    }

    #[test]
    fn the_look_is_decided_once_from_the_probe_then_the_terminal_name() {
        assert_eq!(
            look_from(Some(true), Some("linux"), None).marker,
            Marker::Braille
        );
        assert_eq!(
            look_from(Some(false), Some("xterm"), None).marker,
            Marker::HalfBlock
        );
        assert_eq!(
            look_from(None, Some("linux"), None).marker,
            Marker::HalfBlock
        );
        assert_eq!(
            look_from(None, Some("xterm-256color"), None).marker,
            Marker::Braille
        );
        assert!(look_from(None, None, Some("truecolor")).truecolor);
        assert!(!look_from(None, None, Some("")).truecolor);
    }

    #[test]
    fn widths_count_cells_not_characters() {
        assert_eq!(cells("\u{65e5}\u{672c}"), 4);
        assert_eq!(cells("abc"), 3);
    }

    #[test]
    fn the_status_line_follows_the_mockup_styles() {
        use crate::tui::draw::draw_status;
        let mut v = repairing();
        let area = Rect::new(0, 0, 120, 1);
        let buf = render(area, |f| draw_status(f, area, &v, 158_000));
        for needle in ["1/9", "repair", "2:38", "WNS", "\u{2192}"] {
            let st = style_of(&buf, needle);
            assert!(st.add_modifier.contains(Modifier::DIM), "{needle} is dim");
            assert!(
                !st.add_modifier.contains(Modifier::BOLD),
                "{needle} is not bold"
            );
        }
        assert_eq!(style_of(&buf, "\u{26a0} 0").fg, Some(Color::Yellow));
        assert_eq!(
            style_of(&buf, "\u{2717} 0").fg,
            Some(Color::Red),
            "red at zero too"
        );
        v.set_bad_events(3);
        let buf = render(area, |f| draw_status(f, area, &v, 158_000));
        assert!(
            text(&buf).ends_with("\u{2717} 0 \u{b7} 3 bad events\n"),
            "{}",
            text(&buf)
        );
    }
}
