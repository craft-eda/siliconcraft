//! The text of the history rows, as plain strings.
//!
//! Plain output prints these strings; the terminal UI styles the same strings (see
//! `tui::draw::history_lines`), so both show the same text. No terminal code here.

use sc_api::diag::Severity;
use sc_api::event::StepStatus;

use crate::view::HistoryItem;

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
pub fn fmt_column(values: &[Option<f64>]) -> Vec<String> {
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

/// The unit of the metric families we know, by name pattern. Names that fit no pattern have
/// no unit: a count called `area` stays a count.
const UNITS: &[(&str, &str)] = &[
    ("timing.wns.*", "ns"),
    ("timing.tns.*", "ns"),
    ("**.timing.*.wns", "ns"),
    ("**.timing.*.tns", "ns"),
    ("**.*area_um2", "um\u{b2}"),
];

/// The unit shown after the value of metric `name`, if its family has one.
#[must_use]
pub fn metric_unit(name: &str) -> Option<&'static str> {
    UNITS
        .iter()
        .find(|(pattern, _)| name_matches(pattern, name))
        .map(|(_, unit)| *unit)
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
    let mut text = format!("{} {}", metric_label(name, command), fmt_value(value));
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
            ..
        } => {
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
        HistoryItem::Typed(line) => vec![format!("\u{203a} {}", clean(line))],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(metric_unit("synth.map.area_um2"), Some("um\u{b2}"));
        assert_eq!(metric_unit("area_um2"), Some("um\u{b2}"));
        // Counts and user names get no unit.
        assert_eq!(metric_unit("timing.violators.setup.area"), None);
        assert_eq!(metric_unit("clock.wns"), None);
        assert_eq!(metric_unit("cells"), None);
        assert_eq!(metric_unit("timing.wns"), None);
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
            metric_label("synth.map.area_um2", Some("synth.map")),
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
            "WNS setup \u{2212}13.98 ns"
        );
        assert_eq!(
            metric_text("synth.map.area_um2", 133_284.0, Some("synth.map")),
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
            step: "synth.map".into(),
            command: "synth.map".into(),
            status: StepStatus::Ok,
            elapsed_ms: Some(11_700),
            summary: vec![("cells".into(), 17148.0)],
        };
        assert_eq!(
            history_text(&item, false),
            ["\u{2713} synth.map  cells 17 148"]
        );
    }
}
