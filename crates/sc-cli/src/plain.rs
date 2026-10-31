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

/// A metric value for people: integers without decimals, else two decimals from 1 up, three
/// below 1 and scientific below 0.001; digits in groups of three with a space; a true minus
/// sign (U+2212).
#[must_use]
pub fn fmt_value(value: f64) -> String {
    if !value.is_finite() {
        return format!("{value}");
    }
    let abs = value.abs();
    let body = if abs.fract() == 0.0 && abs < 1e15 {
        group(&format!("{abs:.0}"))
    } else if abs >= 1.0 {
        let text = format!("{abs:.2}");
        let (int, frac) = text.split_once('.').unwrap_or((&text, ""));
        format!("{}.{frac}", group(int))
    } else if abs >= 1e-3 {
        format!("{abs:.3}")
    } else {
        format!("{abs:.2e}")
    };
    if value < 0.0 {
        format!("\u{2212}{body}")
    } else {
        body
    }
}

fn last_segment(name: &str) -> &str {
    name.rsplit('.').next().unwrap_or(name)
}

/// The label of a metric: timing metrics in capitals, others as named.
#[must_use]
pub fn metric_label(name: &str) -> String {
    match last_segment(name) {
        "wns" | "tns" => last_segment(name).to_uppercase(),
        _ => name.to_owned(),
    }
}

/// The unit shown after a metric value, if the name tells one.
#[must_use]
pub fn metric_unit(name: &str) -> Option<&'static str> {
    match last_segment(name) {
        "wns" | "tns" | "slack" => Some("ns"),
        "area" => Some("um\u{b2}"),
        _ => None,
    }
}

/// One metric as `label value unit`.
#[must_use]
pub fn metric_text(name: &str, value: f64) -> String {
    let mut s = format!("{} {}", metric_label(name), fmt_value(value));
    if let Some(u) = metric_unit(name) {
        s.push(' ');
        s.push_str(u);
    }
    s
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
            status,
            summary,
            ..
        } => {
            let mut parts = vec![format!("{} {step}", status_glyph(*status))];
            match status {
                StepStatus::Ok => {}
                StepStatus::Failed => parts.push("failed".to_owned()),
                StepStatus::Disabled => parts.push("disabled".to_owned()),
            }
            parts.extend(summary.iter().map(|(n, v)| metric_text(n, *v)));
            vec![parts.join(SEP)]
        }
        HistoryItem::Diag(d) => vec![format!(
            "{}[{}]: {}",
            severity_word(d.severity()),
            d.code().as_str(),
            d.message
        )],
        HistoryItem::Typed(line) => vec![format!("\u{203a} {line}")],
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
    }

    #[test]
    fn metrics_carry_label_and_unit() {
        assert_eq!(metric_text("wns", -13.98), "WNS \u{2212}13.98 ns");
        assert_eq!(
            metric_text("route.area", 133_284.0),
            "route.area 133 284 um\u{b2}"
        );
        assert_eq!(metric_text("cells", 17148.0), "cells 17 148");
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
