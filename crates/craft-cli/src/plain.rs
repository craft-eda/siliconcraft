//! The text of the history rows, as plain strings.
//!
//! Plain output prints these strings; the terminal UI styles the same strings (see
//! `tui::draw::history_lines`), so both show the same text. No terminal code here.

use std::fmt::Write as _;
use std::io::Write;

use craft_api::diag::{Diagnostic, Severity};
use craft_api::event::{Event, EventBody, Metric, StepStatus};
use sc_app::sink::Sink;
use sc_app::stream::StreamEvent;

use crate::endview::{Role, Seg, result_segs, segs_text, table_lines};
use crate::snippet::Snippets;
use crate::view::{HistoryItem, View};

/// The separator between the parts of a result line.
pub const SEP: &str = "  ";

/// The glyph of a finished step.
#[must_use]
pub fn status_glyph(s: StepStatus) -> &'static str {
    match s {
        StepStatus::Ok => "\u{2713}",
        StepStatus::Failed => "\u{2717}",
        StepStatus::Disabled => "-",
    }
}

/// The word for a severity.
#[must_use]
pub fn severity_word(s: Severity) -> &'static str {
    match s {
        Severity::Error => "error",
        Severity::Warning => "warning",
        Severity::Note => "note",
    }
}

fn group(digits: &str) -> String {
    let n = digits.len();
    let mut out = String::with_capacity(n + n / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (n - i).is_multiple_of(3) {
            out.push(' ');
        }
        out.push(c);
    }
    out
}

/// Whether `c` must not reach a terminal from model text: control characters (escape
/// sequences, carriage returns) and the bidirectional controls that reorder what is shown.
#[must_use]
pub fn is_hidden(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
        )
}

/// `text` without control and bidirectional control characters.
#[must_use]
pub fn clean(text: &str) -> String {
    text.chars().filter(|c| !is_hidden(*c)).collect()
}

fn sign(value: f64, body: String) -> String {
    let zero = body.chars().all(|c| matches!(c, '0' | '.' | ' '));
    if value < 0.0 && !zero {
        format!("\u{2212}{body}")
    } else {
        body
    }
}

fn special(value: f64) -> Option<String> {
    if value.is_nan() {
        Some("nan".to_owned())
    } else if value.is_infinite() {
        Some(sign(value, "inf".to_owned()))
    } else {
        None
    }
}

/// `value` with `decimals` decimals, digits in groups of three with a space and a true minus
/// sign (U+2212). `nan` and `inf` are written as words.
#[must_use]
pub fn fmt_fixed(value: f64, decimals: usize) -> String {
    if let Some(word) = special(value) {
        return word;
    }
    let text = format!("{:.decimals$}", value.abs());
    let body = match text.split_once('.') {
        Some((int, frac)) => format!("{}.{frac}", group(int)),
        None => group(&text),
    };
    sign(value, body)
}

/// `value` in scientific notation with `decimals` digits after the point and a true minus sign
/// (U+2212) before the mantissa and the exponent: `3.4e\u{2212}4`. `nan` and `inf` are words.
#[must_use]
pub fn fmt_sci(value: f64, decimals: usize) -> String {
    if let Some(word) = special(value) {
        return word;
    }
    // `-0.0` and values that round to zero print as `0`.
    let text = format!("{:.decimals$e}", value.abs());
    sign(value, text.replace('-', "\u{2212}"))
}

/// A metric value for people: integers without decimals, else two decimals from 1 up, three
/// below 1 and scientific below 0.001 and from 1e15 up.
#[must_use]
pub fn fmt_value(value: f64) -> String {
    if let Some(word) = special(value) {
        return word;
    }
    let abs = value.abs();
    if abs >= 1e15 || (abs != 0.0 && abs < 1e-3) {
        sign(value, format!("{abs:.2e}"))
    } else if abs.fract() == 0.0 {
        fmt_fixed(value, 0)
    } else if abs >= 1.0 {
        fmt_fixed(value, 2)
    } else {
        fmt_fixed(value, 3)
    }
}

/// The cells of one table column: the same number of decimals for every value (none when all
/// are whole, two when one is 1 or more, else three); a missing value is `-`. A column with a
/// value that is not finite or is huge falls back to [`fmt_value`].
#[must_use]
#[cfg(test)]
pub(crate) fn fmt_column(values: &[Option<f64>]) -> Vec<String> {
    let present: Vec<f64> = values.iter().flatten().copied().collect();
    let plain = present.iter().all(|v| v.is_finite() && v.abs() < 1e15);
    let decimals = if present.iter().all(|v| v.fract() == 0.0) {
        0
    } else if present.iter().any(|v| v.abs() >= 1.0) {
        2
    } else {
        3
    };
    values
        .iter()
        .map(|v| match v {
            None => "-".to_owned(),
            Some(x) if plain => fmt_fixed(*x, decimals),
            Some(x) => fmt_value(*x),
        })
        .collect()
}

fn segment_matches(pattern: &str, segment: &str) -> bool {
    match pattern.split_once('*') {
        None => pattern == segment,
        Some((pre, post)) => {
            segment.len() >= pre.len() + post.len()
                && segment.starts_with(pre)
                && segment.ends_with(post)
        }
    }
}

/// Whether the dotted metric `name` fits `pattern`. A pattern segment matches one segment of
/// the name; `*` inside a segment matches any text (`*area_um2`); a leading `**` segment
/// lets the name have any number of segments before the rest.
#[must_use]
pub fn name_matches(pattern: &str, name: &str) -> bool {
    let pats: Vec<&str> = pattern.split('.').collect();
    let segs: Vec<&str> = name.split('.').collect();
    let (pats, segs) = match pats.split_first() {
        Some((&"**", rest)) => {
            if segs.len() < rest.len() {
                return false;
            }
            (rest.to_vec(), segs[segs.len() - rest.len()..].to_vec())
        }
        _ => (pats, segs),
    };
    pats.len() == segs.len() && pats.iter().zip(&segs).all(|(p, s)| segment_matches(p, s))
}

/// The unit of the metric families we know, by name pattern, and the factor from the value
/// of the metric to the value shown: the timing metrics are in ps and shown in ns. Names that
/// fit no pattern have no unit and are shown as they are: a count called `area` stays a count.
const UNITS: &[(&str, &str, f64)] = &[
    ("timing.wns.*", "ns", 1e-3),
    ("timing.tns.*", "ns", 1e-3),
    ("**.timing.*.wns", "ns", 1e-3),
    ("**.timing.*.tns", "ns", 1e-3),
    ("**.*area_um2", "um\u{b2}", 1.0),
];

fn family(name: &str) -> Option<&'static (&'static str, &'static str, f64)> {
    UNITS
        .iter()
        .find(|(pattern, _, _)| name_matches(pattern, name))
}

/// The unit shown after the value of metric `name`, if its family has one.
#[must_use]
pub fn metric_unit(name: &str) -> Option<&'static str> {
    family(name).map(|(_, unit, _)| *unit)
}

/// The factor from the value of metric `name` to the value shown next to its unit.
#[must_use]
pub fn metric_scale(name: &str) -> f64 {
    family(name).map_or(1.0, |(_, _, scale)| *scale)
}

/// The value of metric `name` as shown next to its unit.
#[must_use]
pub fn metric_shown(name: &str, value: f64) -> f64 {
    value * metric_scale(name)
}

fn timing_kind(segment: &str) -> bool {
    matches!(segment, "wns" | "tns")
}

/// The label of a metric. The prefix `command.` is dropped; timing metrics read `WNS corner`
/// (`timing.wns.setup`, `place.timing.cgp.wns`); a name ending in `_um2` loses it, as the
/// unit follows the value.
#[must_use]
pub fn metric_label(name: &str, command: Option<&str>) -> String {
    let name = clean(name);
    let unit = metric_unit(&name);
    let command = command.map(clean);
    let short = command
        .as_deref()
        .and_then(|c| name.strip_prefix(c))
        .and_then(|rest| rest.strip_prefix('.'))
        .filter(|rest| !rest.is_empty())
        .unwrap_or(&name);
    let segs: Vec<&str> = short.split('.').collect();
    let n = segs.len();
    if n == 3 && segs[0] == "timing" && timing_kind(segs[1]) {
        return format!("{} {}", segs[1].to_uppercase(), segs[2]);
    }
    if n >= 3 && segs[n - 3] == "timing" && timing_kind(segs[n - 1]) {
        return format!("{} {}", segs[n - 1].to_uppercase(), segs[n - 2]);
    }
    match short.strip_suffix("_um2") {
        Some(base) if !base.is_empty() && unit.is_some() => base.to_owned(),
        _ => short.to_owned(),
    }
}

/// One metric as `label value unit`.
#[must_use]
pub fn metric_text(name: &str, value: f64, command: Option<&str>) -> String {
    let mut text = format!(
        "{} {}",
        metric_label(name, command),
        fmt_value(metric_shown(name, value))
    );
    if let Some(unit) = metric_unit(name) {
        text.push(' ');
        text.push_str(unit);
    }
    text
}

/// The text of a time span: `11.7 s` below a minute, `2 m 05 s` from a minute.
#[must_use]
pub fn duration_text(ms: u64) -> String {
    if ms < 1_000 {
        format!("{ms} ms")
    } else if ms < 60_000 {
        format!("{}.{} s", ms / 1_000, ms % 1_000 / 100)
    } else {
        let s = ms / 1_000;
        format!("{} m {:02} s", s / 60, s % 60)
    }
}

/// The clock text of a time span: `0:42`, `1:05:09` from an hour.
#[must_use]
pub fn clock_text(ms: u64) -> String {
    let s = ms / 1_000;
    if s >= 3_600 {
        format!("{}:{:02}:{:02}", s / 3_600, s % 3_600 / 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

/// A count of loops as a number to format; it does not reach 2^53.
#[allow(clippy::cast_precision_loss)]
fn more_loops(n: u64) -> f64 {
    n as f64
}

/// The text rows of a history item. `color` is reserved for the escape codes of plain
/// output; the rows carry none yet. A header has no plain row.
#[must_use]
pub fn history_text(item: &HistoryItem, _color: bool) -> Vec<String> {
    match item {
        HistoryItem::Header { .. } => Vec::new(),
        HistoryItem::StepResult {
            step,
            command,
            status,
            summary,
            outcome,
            ..
        } => {
            if let Some(o) = outcome {
                return vec![segs_text(&result_segs(step, command, *status, o))];
            }
            let mut parts = vec![format!("{} {}", status_glyph(*status), clean(step))];
            match status {
                StepStatus::Ok => {}
                StepStatus::Failed => parts.push("failed".to_owned()),
                StepStatus::Disabled => parts.push("disabled".to_owned()),
            }
            parts.extend(
                summary
                    .iter()
                    .map(|(name, value)| metric_text(name, *value, Some(command))),
            );
            vec![parts.join(SEP)]
        }
        HistoryItem::FinalTable(o) => table_lines(o),
        HistoryItem::MoreLoops(n) => vec![format!(
            "    {} more loop{} in the run record",
            fmt_fixed(more_loops(*n), 0),
            if *n == 1 { "" } else { "s" }
        )],
        HistoryItem::Diag(d) => vec![format!(
            "{}[{}]: {}",
            severity_word(d.severity()),
            d.code().as_str(),
            d.message
                .split('\n')
                .map(clean)
                .collect::<Vec<_>>()
                .join("\n")
        )],
        HistoryItem::Repeated(1) => {
            vec!["1 repeated diagnostic not shown; it is in the run record".to_owned()]
        }
        HistoryItem::Repeated(n) => vec![format!(
            "{} repeated diagnostics not shown; all are in the run record",
            fmt_fixed(more_loops(*n), 0)
        )],
        HistoryItem::Folded { code, slang, count } => vec![format!(
            "note: {count} more {}{} in the run record",
            clean(code),
            slang
                .as_ref()
                .map_or_else(String::new, |s| format!(" ({})", clean(s)))
        )],
        HistoryItem::Typed(line) => vec![format!("\u{203a} {}", clean(line))],
    }
}

const RESET: &str = "\x1b[0m";
const BOLD: &str = "\x1b[1m";
const DIM: &str = "\x1b[2m";

/// The escape of a part of a line; the glyph follows the status.
fn role_style(role: Role, status: StepStatus) -> &'static str {
    match role {
        Role::Glyph => status_style(status),
        Role::Name => BOLD,
        Role::Command | Role::Dim => DIM,
        Role::Plain => "",
        Role::Good => "\x1b[32m",
        Role::Bad => "\x1b[31m",
        Role::Warn => "\x1b[33m",
    }
}

fn ansi_segs(segs: &[Seg], status: StepStatus) -> String {
    let mut out = String::new();
    for s in segs {
        match role_style(s.role, status) {
            "" => out.push_str(&s.text),
            style => {
                let _ = write!(out, "{style}{}{RESET}", s.text);
            }
        }
    }
    out
}

fn severity_style(s: Severity) -> &'static str {
    match s {
        Severity::Error => "\x1b[1;91m",
        Severity::Warning => "\x1b[1;33m",
        Severity::Note => "\x1b[1;92m",
    }
}

fn status_style(s: StepStatus) -> &'static str {
    match s {
        StepStatus::Ok => "\x1b[32m",
        StepStatus::Failed => "\x1b[1;31m",
        StepStatus::Disabled => "\x1b[2m",
    }
}

fn write_error(e: &std::io::Error) -> Diagnostic {
    Diagnostic::new(
        craft_format::IO0002,
        format!("cannot write to the terminal: {e}"),
    )
}

/// The text of one history row with its snippets, lines ending in a newline. With `color`
/// the glyph of a result and the severity of a diagnostic carry ANSI colours. A header has
/// no text. No time, thread count, build id or run directory is ever printed.
#[must_use]
pub fn item_text(item: &HistoryItem, color: bool, snippets: &mut Snippets) -> String {
    let mut out = String::new();
    if color {
        match item {
            HistoryItem::StepResult {
                step,
                command,
                status,
                outcome: Some(o),
                ..
            } => {
                let segs = result_segs(step, command, *status, o);
                return format!("{}\n", ansi_segs(&segs, *status));
            }
            HistoryItem::FinalTable(_) | HistoryItem::MoreLoops(_) | HistoryItem::Repeated(_) => {
                for line in history_text(item, color) {
                    let _ = writeln!(out, "{DIM}{line}{RESET}");
                }
                return out;
            }
            _ => {}
        }
    }
    for line in history_text(item, color) {
        match item {
            HistoryItem::StepResult { status, .. } if color => {
                let glyph = status_glyph(*status);
                let rest = line.strip_prefix(glyph).unwrap_or(&line);
                let _ = write!(out, "{}{glyph}{RESET}{rest}", status_style(*status));
            }
            HistoryItem::Diag(d) if color => {
                let sev = severity_word(d.severity());
                let rest = line.strip_prefix(sev).unwrap_or(&line);
                let (code, msg) = rest.split_once("]: ").unwrap_or((rest, ""));
                let _ = write!(
                    out,
                    "{}{sev}{code}]{RESET}{BOLD}: {msg}{RESET}",
                    severity_style(d.severity())
                );
            }
            _ => out.push_str(&line),
        }
        out.push('\n');
    }
    if let HistoryItem::Diag(d) = item {
        out.push_str(&snippets.locations(d, color));
    }
    out
}

/// Plain output: per step one result line and its diagnostics with snippets, in the order of
/// the record. It has no time, thread count, build id or run directory, so two runs print the
/// same bytes. It is a [`Sink`]: the result line of a step is written when the step ends,
/// with the summary metrics of the command.
pub struct PlainOut<W: Write> {
    out: W,
    color: bool,
    view: View,
    snippets: Snippets,
    /// The events of a step that ended, held until its metrics arrive.
    pending: Vec<Event>,
    /// Dropped counts of the view that were already reported.
    reported: (u64, u64),
}

impl<W: Write> std::fmt::Debug for PlainOut<W> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PlainOut")
            .field("color", &self.color)
            .finish_non_exhaustive()
    }
}

impl<W: Write> PlainOut<W> {
    /// A sink that writes to `out`. `view` knows the summary metrics of the commands.
    pub fn new(out: W, color: bool, view: View) -> Self {
        Self {
            out,
            color,
            view,
            snippets: Snippets::new(),
            pending: Vec::new(),
            reported: (0, 0),
        }
    }

    /// Prints one diagnostic that belongs to no step, such as a failure before the run.
    ///
    /// # Errors
    /// `IO0002` if the stream cannot be written.
    pub fn diagnostic(&mut self, d: &Diagnostic) -> Result<(), Diagnostic> {
        let item = HistoryItem::Diag(Box::new(d.clone()));
        let text = item_text(&item, self.color, &mut self.snippets);
        self.out
            .write_all(text.as_bytes())
            .map_err(|e| write_error(&e))?;
        self.out.flush().map_err(|e| write_error(&e))
    }

    fn drain(&mut self) -> Result<(), Diagnostic> {
        let mut text = String::new();
        for item in self.view.take_history() {
            text.push_str(&item_text(&item, self.color, &mut self.snippets));
        }
        // The view keeps a bounded number of rows; say what it could not keep.
        let (diags, rows) = (self.view.diags_dropped(), self.view.rows_dropped());
        if diags > self.reported.0 {
            let _ = writeln!(text, "{} diagnostics not shown", diags - self.reported.0);
        }
        if rows > self.reported.1 {
            let _ = writeln!(text, "{} rows not shown", rows - self.reported.1);
        }
        self.reported = (diags, rows);
        self.out
            .write_all(text.as_bytes())
            .map_err(|e| write_error(&e))?;
        self.out.flush().map_err(|e| write_error(&e))
    }

    /// Feeds the held events and `metrics` to the view: the begin and diagnostics, then the
    /// metrics, then the end, so the result line has its summary.
    fn flush_pending(&mut self, metrics: &[Metric]) -> Result<(), Diagnostic> {
        let events = std::mem::take(&mut self.pending);
        let (ends, rest): (Vec<_>, Vec<_>) = events
            .iter()
            .partition(|e| matches!(e.body, EventBody::StepEnd { .. }));
        for e in rest {
            self.view.record(e, 0);
        }
        for m in metrics {
            self.view.live(&StreamEvent::Metric(m.clone()), 0);
        }
        for e in ends {
            self.view.record(e, 0);
        }
        self.drain()
    }
}

impl<W: Write> Sink for PlainOut<W> {
    fn rtl(&mut self, rtl: &sc_app::sink::RtlText) {
        self.snippets.set_rtl(rtl);
    }

    fn events(&mut self, events: &[Event]) -> Result<(), Diagnostic> {
        self.flush_pending(&[])?;
        if events
            .iter()
            .any(|e| matches!(e.body, EventBody::StepEnd { .. }))
        {
            self.pending = events.to_vec();
            return Ok(());
        }
        for e in events {
            self.view.record(e, 0);
        }
        self.view.flush_held();
        self.drain()
    }

    fn metrics(&mut self, metrics: &[Metric]) -> Result<(), Diagnostic> {
        if self.pending.is_empty() {
            return Ok(());
        }
        self.flush_pending(metrics)
    }

    fn finish(&mut self) -> Result<(), Diagnostic> {
        self.flush_pending(&[])?;
        self.view.flush_held();
        self.view.end_run();
        self.drain()
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::manual_assert_eq,
    reason = "test code"
)]
mod tests {
    use super::*;
    use craft_api::command::{Command, CommandKind, CommandMeta, Registry as _, Stability};
    use craft_kernel::Ctx;
    use schemars::JsonSchema;
    use serde::Deserialize;
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Default)]
    struct Buf(Arc<Mutex<Vec<u8>>>);

    impl Write for Buf {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl Buf {
        fn text(&self) -> String {
            String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
        }
    }

    #[derive(Deserialize, JsonSchema)]
    struct NoParams {}

    struct Cmd;

    impl Command<Ctx> for Cmd {
        type Params = NoParams;
        type Output = ();

        fn meta(&self) -> CommandMeta {
            CommandMeta::new(
                "t.cmd",
                "A test command.",
                CommandKind::Mutation,
                Stability::Experimental,
                &[],
                &[],
            )
            .with_stub_help()
            .with_summary(&["cells"])
        }

        fn run(&self, _: &mut Ctx, _: NoParams) -> Result<(), Diagnostic> {
            Ok(())
        }
    }

    fn plain(color: bool) -> (PlainOut<Buf>, Buf) {
        let mut reg = sc_app::Registry::new();
        reg.add(Box::new(Cmd));
        let b = Buf::default();
        (PlainOut::new(b.clone(), color, View::new(&reg)), b)
    }

    fn ev(body: EventBody) -> Event {
        Event {
            step: "s".into(),
            body,
        }
    }

    fn step(status: StepStatus, extra: Vec<Event>) -> Vec<Event> {
        let mut v = vec![ev(EventBody::StepBegin {
            command: "t.cmd".into(),
            pipeline: None,
        })];
        v.extend(extra);
        v.push(ev(EventBody::StepEnd {
            status,
            backends: BTreeMap::new(),
        }));
        v
    }

    fn diag(d: Diagnostic) -> Event {
        ev(EventBody::Diagnostic {
            task: None,
            seq: 0,
            diagnostic: Box::new(d),
        })
    }

    fn cells(v: f64) -> Metric {
        Metric {
            step: "s".into(),
            seq: 0,
            iter: None,
            name: "cells".into(),
            value: v,
        }
    }

    #[test]
    fn result_line_has_summary_and_no_time() {
        let (mut p, b) = plain(false);
        p.events(&step(StepStatus::Ok, vec![])).unwrap();
        p.metrics(&[cells(17148.0)]).unwrap();
        p.finish().unwrap();
        assert_eq!(b.text(), "\u{2713} s  cells 17 148\n");
    }

    #[test]
    fn diagnostics_follow_the_result_with_snippets() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.lib");
        std::fs::write(&path, "abc\ndef\n").unwrap();
        let file = path.to_str().unwrap();
        let bad = Diagnostic::new(craft_api::diag::Code::error("LIB0001"), "bad").at(
            craft_api::diag::Location::Span {
                file: file.into(),
                start: 4,
                end: 7,
            },
        );
        let (mut sink, buf) = plain(false);
        sink.events(&step(StepStatus::Failed, vec![diag(bad)]))
            .unwrap();
        sink.metrics(&[]).unwrap();
        sink.finish().unwrap();
        let text = buf.text();
        assert!(
            text.starts_with("\u{2717} s  failed\nerror[LIB0001]: bad\n"),
            "{text}"
        );
        assert!(text.contains("\n2 | def\n"), "{text}");
    }

    #[test]
    fn repeated_diagnostics_fold_after_the_first_three_and_a_summary() {
        let warn = |slang: &str, n: u32| {
            diag(
                Diagnostic::new(craft_api::diag::Code::warning("RTL0402"), format!("w{n}"))
                    .with_payload(serde_json::json!({ "slang": slang })),
            )
        };
        let err = |n: u32| {
            diag(Diagnostic::new(
                craft_api::diag::Code::error("RTL0001"),
                format!("e{n}"),
            ))
        };
        let (mut sink, buf) = plain(false);
        sink.events(&step(
            StepStatus::Failed,
            vec![
                warn("UnnamedGenerate", 1),
                warn("CaseDefault", 2),
                warn("UnnamedGenerate", 3),
                err(1),
                warn("UnnamedGenerate", 4),
                warn("UnnamedGenerate", 5),
                warn("UnnamedGenerate", 6),
                err(2),
            ],
        ))
        .unwrap();
        sink.metrics(&[]).unwrap();
        sink.finish().unwrap();
        assert_eq!(
            buf.text(),
            "\u{2717} s  failed\n\
             warning[RTL0402]: w1\n\
             warning[RTL0402]: w2\n\
             warning[RTL0402]: w3\n\
             error[RTL0001]: e1\n\
             warning[RTL0402]: w4\n\
             error[RTL0001]: e2\n\
             note: 2 more RTL0402 (UnnamedGenerate) in the run record\n"
        );
    }

    /// Runs `steps` (name, diagnostics) through a plain sink, one step each, and returns the text.
    fn run_steps(steps: Vec<(&str, Vec<Diagnostic>)>) -> String {
        let (mut sink, buf) = plain(false);
        for (name, diags) in steps {
            let mut events = step(StepStatus::Ok, diags.into_iter().map(diag).collect());
            for e in &mut events {
                e.step = name.into();
            }
            sink.events(&events).unwrap();
            sink.metrics(&[]).unwrap();
        }
        sink.finish().unwrap();
        buf.text()
    }

    fn note_at(msg: &str, file: Option<&str>) -> Diagnostic {
        let d = Diagnostic::new(craft_api::diag::Code::note("TIM0207"), msg);
        match file {
            Some(f) => d.at(craft_api::diag::Location::Span {
                file: f.into(),
                start: 0,
                end: 1,
            }),
            None => d,
        }
    }

    #[test]
    fn a_note_of_an_earlier_step_with_other_numbers_is_not_printed_again() {
        let t = run_steps(vec![
            ("a", vec![note_at("clock 1.5 ns, 12 pins", None)]),
            ("b", vec![note_at("clock 2.25 ns, 130 pins", None)]),
        ]);
        assert_eq!(
            t,
            "\u{2713} a\nnote[TIM0207]: clock 1.5 ns, 12 pins\n\u{2713} b\n\
             1 repeated diagnostic not shown; it is in the run record\n"
        );
    }

    #[test]
    fn the_end_line_counts_and_names_the_plural() {
        let t = run_steps(vec![
            ("a", vec![note_at("n 1", None)]),
            ("b", vec![note_at("n 2", None)]),
            ("c", vec![note_at("n 3", None)]),
        ]);
        assert!(
            t.ends_with("2 repeated diagnostics not shown; all are in the run record\n"),
            "{t}"
        );
        assert_eq!(t.matches("note[").count(), 1, "{t}");
    }

    #[test]
    fn a_warning_repeats_only_with_exactly_the_same_text() {
        let w = |m: &str| Diagnostic::new(craft_api::diag::Code::warning("TIM0110"), m);
        let t = run_steps(vec![
            ("a", vec![w("same"), w("n 1")]),
            ("b", vec![w("same"), w("n 2")]),
        ]);
        assert_eq!(t.matches("warning[TIM0110]: same").count(), 1, "{t}");
        assert!(t.contains("warning[TIM0110]: n 1\n"), "{t}");
        assert!(t.contains("warning[TIM0110]: n 2\n"), "{t}");
        assert!(
            t.ends_with("1 repeated diagnostic not shown; it is in the run record\n"),
            "{t}"
        );
    }

    #[test]
    fn an_error_is_printed_every_time() {
        let e = || Diagnostic::new(craft_api::diag::Code::error("RTL0001"), "bad");
        let t = run_steps(vec![("a", vec![e()]), ("b", vec![e()])]);
        assert_eq!(t.matches("error[RTL0001]: bad").count(), 2, "{t}");
        assert!(!t.contains("repeated"), "{t}");
    }

    #[test]
    fn a_note_at_another_place_is_printed() {
        let t = run_steps(vec![
            ("a", vec![note_at("same 1", Some("x.sdc"))]),
            ("b", vec![note_at("same 2", Some("y.sdc"))]),
            ("c", vec![note_at("same 3", None)]),
        ]);
        assert_eq!(t.matches("note[TIM0207]").count(), 3, "{t}");
        assert!(!t.contains("repeated"), "{t}");
    }

    #[test]
    fn a_diagnostic_the_fold_never_drew_is_drawn_in_a_later_step() {
        let n = |m: &str| note_at(m, None);
        let t = run_steps(vec![
            (
                "a",
                ["alpha", "beta", "gamma", "delta", "eps"]
                    .map(n)
                    .into_iter()
                    .collect(),
            ),
            ("b", vec![n("delta"), n("alpha")]),
        ]);
        assert!(t.contains("note[TIM0207]: delta\n"), "{t}");
        assert_eq!(t.matches("note[TIM0207]: alpha").count(), 1, "{t}");
        assert!(t.contains("note: 2 more TIM0207 in the run record"), "{t}");
        assert!(
            t.ends_with("1 repeated diagnostic not shown; it is in the run record\n"),
            "{t}"
        );
    }

    #[test]
    fn a_note_at_the_same_place_repeats_and_names_of_objects_stay_distinct() {
        let t = run_steps(vec![
            (
                "a",
                vec![
                    note_at("clock 1 ns", Some("x.sdc")),
                    note_at("net n12", None),
                ],
            ),
            (
                "b",
                vec![
                    note_at("clock 2 ns", Some("x.sdc")),
                    note_at("net n13", None),
                ],
            ),
        ]);
        assert_eq!(t.matches("clock").count(), 1, "{t}");
        assert!(t.contains("net n12") && t.contains("net n13"), "{t}");
        assert!(
            t.ends_with("1 repeated diagnostic not shown; it is in the run record\n"),
            "{t}"
        );
    }

    #[test]
    fn colour_marks_glyph_and_severity() {
        let (mut p, b) = plain(true);
        p.events(&step(
            StepStatus::Failed,
            vec![
                diag(Diagnostic::new(craft_api::diag::API0001, "e")),
                diag(
                    Diagnostic::new(craft_api::diag::API0001, "w").with_severity(Severity::Warning),
                ),
            ],
        ))
        .unwrap();
        p.finish().unwrap();
        let t = b.text();
        assert!(t.contains("\x1b[1;31m\u{2717}\x1b[0m s  failed"), "{t:?}");
        assert!(
            t.contains("\x1b[1;91merror[API0001]\x1b[0m\x1b[1m: e\x1b[0m\n"),
            "{t:?}"
        );
        assert!(t.contains("\x1b[1;33mwarning"), "{t:?}");
    }

    #[test]
    fn dropped_diagnostics_are_counted_in_a_line() {
        let (mut sink, buf) = plain(false);
        let notes = (0..10_050)
            .map(|i| {
                diag(
                    Diagnostic::new(craft_api::diag::API0001, format!("n{i}"))
                        .with_severity(Severity::Note)
                        .with_payload(serde_json::json!({ "slang": format!("k{i}") })),
                )
            })
            .collect();
        sink.events(&step(StepStatus::Ok, notes)).unwrap();
        sink.metrics(&[]).unwrap();
        sink.finish().unwrap();
        let text = buf.text();
        let last = text.lines().last().unwrap();
        let n: u64 = last
            .strip_suffix(" diagnostics not shown")
            .unwrap_or_else(|| panic!("{last}"))
            .parse()
            .unwrap();
        assert!(n >= 50, "{n}");
        assert_eq!(text.matches("not shown").count(), 1);
    }

    #[test]
    fn diagnostics_before_a_step_print_at_once() {
        let (mut p, b) = plain(false);
        p.events(&[diag(
            Diagnostic::new(craft_api::diag::API0001, "w").with_severity(Severity::Warning),
        )])
        .unwrap();
        assert_eq!(b.text(), "warning[API0001]: w\n");
    }

    #[test]
    fn values_are_grouped_and_signed() {
        assert_eq!(fmt_value(17148.0), "17 148");
        assert_eq!(fmt_value(-2104.0), "\u{2212}2 104");
        assert_eq!(fmt_value(-13.98), "\u{2212}13.98");
        assert_eq!(fmt_value(133_284.0), "133 284");
        assert_eq!(fmt_value(0.5), "0.500");
        assert_eq!(fmt_value(0.0), "0");
        assert_eq!(fmt_value(1234.567), "1 234.57");
        assert_eq!(fmt_value(0.000_000_1), "1.00e-7");
        assert_eq!(fmt_value(-0.0), "0");
    }

    #[test]
    fn huge_and_special_values() {
        assert_eq!(fmt_value(1e15), "1.00e15");
        assert_eq!(fmt_value(-2.5e20), "\u{2212}2.50e20");
        assert_eq!(fmt_value(999_999_999_999_999.0), "999 999 999 999 999");
        assert_eq!(fmt_value(f64::NAN), "nan");
        assert_eq!(fmt_value(f64::INFINITY), "inf");
        assert_eq!(fmt_value(f64::NEG_INFINITY), "\u{2212}inf");
        assert_eq!(fmt_fixed(f64::NEG_INFINITY, 2), "\u{2212}inf");
        assert_eq!(fmt_fixed(-0.001, 2), "0.00", "no minus on a zero");
    }

    #[test]
    fn scientific_values_have_a_true_minus_and_words_for_the_rest() {
        assert_eq!(fmt_sci(3.4e-4, 1), "3.4e\u{2212}4");
        assert_eq!(fmt_sci(-3.4e-4, 1), "\u{2212}3.4e\u{2212}4");
        assert_eq!(fmt_sci(1234.5, 2), "1.23e3");
        assert_eq!(fmt_sci(0.0, 1), "0.0e0");
        assert_eq!(fmt_sci(-0.0, 1), "0.0e0");
        assert_eq!(fmt_sci(f64::NAN, 1), "nan");
        assert_eq!(fmt_sci(f64::INFINITY, 1), "inf");
    }

    #[test]
    fn columns_share_their_decimals() {
        let cells = fmt_column(&[Some(-20.5), Some(-15.0), None, Some(-1234.25)]);
        assert_eq!(
            cells,
            ["\u{2212}20.50", "\u{2212}15.00", "-", "\u{2212}1 234.25"]
        );
        assert_eq!(
            fmt_column(&[Some(3.0), Some(-4000.0)]),
            ["3", "\u{2212}4 000"]
        );
        assert_eq!(fmt_column(&[Some(0.25), Some(0.5)]), ["0.250", "0.500"]);
        assert_eq!(fmt_column(&[Some(1.0), Some(f64::NAN)]), ["1", "nan"]);
    }

    #[test]
    fn units_follow_the_metric_family() {
        assert_eq!(metric_unit("timing.wns.setup"), Some("ns"));
        assert_eq!(metric_unit("timing.tns.hold"), Some("ns"));
        assert_eq!(metric_unit("place.timing.cgp.wns"), Some("ns"));
        assert_eq!(metric_unit("cts.build.area_um2"), Some("um\u{b2}"));
        assert_eq!(metric_unit("area_um2"), Some("um\u{b2}"));
        // Counts and user names get no unit.
        assert_eq!(metric_unit("timing.violators.setup.area"), None);
        assert_eq!(metric_unit("clock.wns"), None);
        assert_eq!(metric_unit("cells"), None);
        assert_eq!(metric_unit("timing.wns"), None);
    }

    /// The timing metrics are in ps; the result line shows ns.
    #[test]
    fn timing_metrics_show_ns() {
        assert_eq!(metric_scale("timing.wns.setup"), 1e-3);
        assert_eq!(metric_scale("place.timing.cgp.tns"), 1e-3);
        assert_eq!(metric_scale("cts.build.area_um2"), 1.0);
        assert_eq!(metric_scale("cells"), 1.0);
        assert_eq!(
            metric_text("timing.wns.setup", 11.343_505_440_165_245, None),
            "WNS setup 0.011 ns"
        );
        assert_eq!(
            metric_text("timing.tns.setup", -2104.0, None),
            "TNS setup \u{2212}2.10 ns"
        );
        assert_eq!(metric_text("cells", 17148.0, None), "cells 17 148");
    }

    #[test]
    fn labels_keep_what_tells_metrics_apart() {
        assert_eq!(metric_label("timing.wns.setup", None), "WNS setup");
        assert_eq!(
            metric_label("place.timing.cgp.wns", Some("place.global")),
            "WNS cgp"
        );
        assert_eq!(
            metric_label("place.global.hpwl", Some("place.global")),
            "hpwl"
        );
        assert_eq!(
            metric_label("place.global.hpwl", Some("place")),
            "global.hpwl"
        );
        assert_eq!(
            metric_label("place.global", Some("place.global")),
            "place.global"
        );
        assert_eq!(
            metric_label("cts.build.area_um2", Some("cts.build")),
            "area"
        );
        assert_eq!(
            metric_label("timing.violators.setup.area", None),
            "timing.violators.setup.area"
        );
        assert_eq!(metric_label("a\u{202e}b\x1b", None), "ab");
    }

    #[test]
    fn metrics_carry_label_and_unit() {
        assert_eq!(
            metric_text("timing.wns.setup", -13.98, None),
            "WNS setup \u{2212}0.014 ns"
        );
        assert_eq!(
            metric_text("cts.build.area_um2", 133_284.0, Some("cts.build")),
            "area 133 284 um\u{b2}"
        );
        assert_eq!(metric_text("cells", 17148.0, None), "cells 17 148");
    }

    #[test]
    fn hidden_characters_are_removed() {
        assert_eq!(
            clean("a\u{202e}b\u{2066}c\u{200f}d\x1b[31me\r\n"),
            "abcd[31me"
        );
        assert_eq!(clean("plain \u{2713}"), "plain \u{2713}");
    }

    #[test]
    fn times_read_well() {
        assert_eq!(duration_text(450), "450 ms");
        assert_eq!(duration_text(11_700), "11.7 s");
        assert_eq!(duration_text(125_000), "2 m 05 s");
        assert_eq!(clock_text(42_000), "0:42");
        assert_eq!(clock_text(3_909_000), "1:05:09");
    }

    #[test]
    fn result_row_text() {
        let item = HistoryItem::StepResult {
            step: "cts.build".into(),
            command: "cts.build".into(),
            status: StepStatus::Ok,
            elapsed_ms: Some(11_700),
            summary: vec![("cells".into(), 17148.0)],
            outcome: None,
        };
        assert_eq!(
            history_text(&item, false),
            ["\u{2713} cts.build  cells 17 148"]
        );
    }

    // ---- the end of a loop ------------------------------------------------------------

    use crate::endview::fixtures::{REPAIR, values_at};
    use craft_api::progress::{Cadence, Kind};

    static LONG: Kind = Kind {
        name: "repair.long",
        cadence: Cadence {
            every: 120,
            headline_change: None,
        },
        ..REPAIR
    };

    fn at(step: &str, body: EventBody) -> Event {
        Event {
            step: step.into(),
            body,
        }
    }

    fn row(step: &str, kind: &str, iter: u32, values: Vec<f64>) -> Event {
        at(
            step,
            EventBody::Row {
                kind: kind.into(),
                iter,
                limit: None,
                target: None,
                values,
                depth: 0,
            },
        )
    }

    fn stop(step: &str, kind: &str, code: &str) -> Event {
        at(
            step,
            EventBody::Stop {
                kind: kind.into(),
                code: code.into(),
                depth: 0,
            },
        )
    }

    /// The rows 1 to `last` of the timing repair of the mockup.
    fn repair_rows_to(last: u32) -> Vec<Event> {
        (1..=last)
            .map(|i| row("repair", "repair", i, values_at(i)))
            .collect()
    }

    fn repair_rows() -> Vec<Event> {
        repair_rows_to(18)
    }

    fn loop_step(status: StepStatus, extra: Vec<Event>) -> Vec<Event> {
        let mut v = vec![at(
            "repair",
            EventBody::StepBegin {
                command: "opt.timing_repair".into(),
                pipeline: None,
            },
        )];
        v.extend(extra);
        v.push(at(
            "repair",
            EventBody::StepEnd {
                status,
                backends: BTreeMap::new(),
            },
        ));
        v
    }

    fn loop_plain(color: bool) -> (PlainOut<Buf>, Buf) {
        let b = Buf::default();
        let view = View::new(&sc_app::Registry::new()).with_kinds(&[&REPAIR, &LONG]);
        (PlainOut::new(b.clone(), color, view), b)
    }

    fn print(color: bool, events: &[Event]) -> String {
        let (mut p, b) = loop_plain(color);
        p.events(events).unwrap();
        p.finish().unwrap();
        b.text()
    }

    const RESULT: &str = "\u{2713} repair  opt.timing_repair   WNS \u{2212}0.214 \u{2192} \u{2212}0.036 ns   TNS \u{2212}38.20 \u{2192} \u{2212}0.94 ns   violators 1 204 \u{2192} 49   area +0.34 %   18 iterations \u{b7} stopped: no accepted move in 3 iterations";

    fn stopped() -> Vec<Event> {
        let mut rows = repair_rows();
        rows.push(stop("repair", "repair", "fix_rate"));
        rows
    }

    #[test]
    fn result_line_has_before_after_and_stop_reason() {
        let text = print(false, &loop_step(StepStatus::Ok, stopped()));
        assert_eq!(text.lines().next().unwrap(), RESULT);
    }

    #[test]
    fn final_table_is_aligned_and_has_no_deltas() {
        let text = print(false, &loop_step(StepStatus::Ok, stopped()));
        let want = [
            RESULT,
            "    iter   accepted   WNS ns   TNS ns   violators    area \u{b5}m\u{b2}   moves",
            "       1        412   \u{2212}0.214   \u{2212}38.20       1 204   1 912 004   resize 301 \u{b7} buffer 104 \u{b7} swap 7",
            "       5        188   \u{2212}0.098    \u{2212}6.41         310   1 916 115   resize 140 \u{b7} buffer 45 \u{b7} swap 3",
            "      10         71   \u{2212}0.061    \u{2212}2.77         122   1 917 640   resize 52 \u{b7} buffer 19",
            "      18         12   \u{2212}0.036    \u{2212}0.94          49   1 918 512   resize 9 \u{b7} buffer 3",
            "    4 of 18 rows; all of them are in the run record",
        ];
        assert_eq!(text, format!("{}\n", want.join("\n")));
    }

    #[test]
    fn final_table_has_first_last_and_the_note() {
        let mut ev: Vec<Event> = (1..=612)
            .map(|i| {
                let mut v = values_at(1);
                v[1] = -1.0 + f64::from(i) / 1000.0;
                row("repair", "repair.long", i, v)
            })
            .collect();
        ev.push(stop("repair", "repair.long", "fix_rate"));
        let text = print(false, &loop_step(StepStatus::Ok, ev));
        let lines: Vec<&str> = text.lines().collect();
        assert!(lines[0].contains("612 iterations"), "{}", lines[0]);
        // The result, the header, the first row, five on the cadence, the last and the note.
        assert_eq!(lines.len(), 1 + 1 + 7 + 1, "{text}");
        let iters: Vec<&str> = lines[2..9]
            .iter()
            .map(|l| l.split_whitespace().next().unwrap())
            .collect();
        assert_eq!(iters, ["1", "120", "240", "360", "480", "600", "612"]);
        assert_eq!(
            lines[9],
            "    7 of 612 rows; all of them are in the run record"
        );
    }

    #[test]
    fn no_note_when_every_row_is_shown() {
        let mut ev = repair_rows_to(1);
        ev.push(stop("repair", "repair", "fix_rate"));
        let text = print(false, &loop_step(StepStatus::Ok, ev));
        assert!(!text.contains("rows;"), "{text}");
    }

    #[test]
    fn cancelled_loop_shows_last_row_and_cancelled() {
        let cancelled = at(
            "repair",
            EventBody::Diagnostic {
                task: None,
                seq: 0,
                diagnostic: Box::new(Diagnostic::new(craft_kernel::codes::CANCELLED, "cancelled")),
            },
        );
        let mut ev = vec![cancelled];
        ev.extend(repair_rows_to(5));
        let text = print(false, &loop_step(StepStatus::Failed, ev));
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines[0],
            "\u{2717} repair  opt.timing_repair   WNS \u{2212}0.214 \u{2192} \u{2212}0.098 ns   TNS \u{2212}38.20 \u{2192} \u{2212}6.41 ns   violators 1 204 \u{2192} 310   area +0.22 %   5 iterations \u{b7} stopped: cancelled"
        );
        assert!(
            lines[1].starts_with("    iter"),
            "the table is still printed"
        );
        assert!(lines[3].trim_start().starts_with("5 "), "{text}");
        assert_eq!(
            lines[4],
            "    2 of 5 rows; all of them are in the run record"
        );
        assert!(lines[5].starts_with("error[KRN0003]"), "{text}");
    }

    #[test]
    fn failed_loop_names_the_failing_code() {
        let bad = at(
            "repair",
            EventBody::Diagnostic {
                task: None,
                seq: 0,
                diagnostic: Box::new(Diagnostic::new(
                    craft_api::diag::Code::error("OPT0042"),
                    "no legal move",
                )),
            },
        );
        let mut ev = vec![bad];
        ev.extend(repair_rows());
        let text = print(false, &loop_step(StepStatus::Failed, ev));
        let first = text.lines().next().unwrap();
        assert!(
            first.starts_with("\u{2717} repair  opt.timing_repair   WNS"),
            "{first}"
        );
        assert!(
            first.ends_with("18 iterations \u{b7} stopped: OPT0042"),
            "{first}"
        );
        assert!(text.contains("    iter"), "{text}");
    }

    #[test]
    fn an_unknown_stop_code_is_shown_as_it_is() {
        let mut ev = repair_rows();
        ev.push(stop("repair", "repair", "mystery"));
        let text = print(false, &loop_step(StepStatus::Ok, ev));
        assert!(
            text.lines()
                .next()
                .unwrap()
                .ends_with("18 iterations \u{b7} stopped: mystery")
        );
    }

    #[test]
    fn plain_block_has_no_escape_byte() {
        let text = print(false, &loop_step(StepStatus::Ok, stopped()));
        assert!(!text.contains('\x1b'), "{text:?}");
    }

    #[test]
    fn plain_block_is_the_same_twice() {
        let a = print(false, &loop_step(StepStatus::Ok, stopped()));
        let b = print(false, &loop_step(StepStatus::Ok, stopped()));
        assert_eq!(a, b);
    }

    #[test]
    fn coloured_block_has_the_same_text() {
        let strip = |s: &str| {
            let mut out = String::new();
            let mut esc = false;
            for c in s.chars() {
                match (esc, c) {
                    (false, '\x1b') => esc = true,
                    (true, 'm') => esc = false,
                    (false, c) => out.push(c),
                    _ => {}
                }
            }
            out
        };
        let plain = print(false, &loop_step(StepStatus::Ok, stopped()));
        let colour = print(true, &loop_step(StepStatus::Ok, stopped()));
        assert!(colour.contains('\x1b'));
        assert_eq!(strip(&colour), plain);
    }

    #[test]
    fn a_failed_step_whose_loop_stopped_shows_the_stop_reason() {
        let bad = at(
            "repair",
            EventBody::Diagnostic {
                task: None,
                seq: 0,
                diagnostic: Box::new(Diagnostic::new(
                    craft_api::diag::Code::error("OPT0042"),
                    "later failure",
                )),
            },
        );
        let mut ev = vec![bad];
        ev.extend(stopped());
        let text = print(false, &loop_step(StepStatus::Failed, ev));
        let first = text.lines().next().unwrap();
        assert!(first.starts_with('\u{2717}'), "{first}");
        assert!(
            first.ends_with("stopped: no accepted move in 3 iterations"),
            "{first}"
        );
    }
}
