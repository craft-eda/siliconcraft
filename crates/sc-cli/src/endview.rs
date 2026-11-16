//! The end of a loop: what the scrollback and the plain output print when a step that ran a loop
//! ends. A result line with `before → after` of the headline figures, the iterations and the
//! stop reason, then a short final table. No terminal code; the terminal view maps the roles of
//! the parts to styles ([`Role`]).
//!
//! The data comes from the record (`EventBody::Row` and `Stop` of the step), never from the rows
//! the live view holds, so the scrollback and the plain output show the same block.
//!
//! Bounds: a [`LoopRecord`] keeps the first row, the last row and the rows that the cadence of
//! the kind picks ([`picked`]), at most [`MAX_KEPT`]. When the list is full it is thinned in
//! place (every second row goes) and the stride doubles, so later picked rows are kept one in
//! `stride`: deterministic, bounded, and spread over the whole loop. Below the bound the rows
//! kept are those [`final_rows`] would pick from the whole list. A step holds at most `MAX_LOOPS` loops (see `view.rs`).

use sc_api::event::StepStatus;
use sc_api::progress::{Change, Field, Kind, StopClass};

use crate::loopview::{
    Row, StopReason, Tone, delta, final_rows, head_of, headline_fields, picked, shown, value_tone,
};
use crate::plain::{SEP, clean, fmt_fixed, status_glyph};

/// The most rows a [`LoopRecord`] keeps, besides the last row. Memory is bounded by it.
pub const MAX_KEPT: usize = 4_096;
/// The indent of the final table and of its note.
const INDENT: &str = "    ";
/// The spaces between the parts of the result line after the command.
const GAP: &str = "   ";

/// How a loop ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum End {
    /// The loop recorded a stop.
    Stop(StopReason),
    /// The step was cancelled before the loop stopped.
    Cancelled,
    /// The step failed before the loop stopped; the code of its first error, if it had one.
    Failed(Option<String>),
    /// The step ended and the loop recorded no stop.
    Open,
}

/// A finished loop as the record has it.
#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    /// The kind of the rows.
    pub kind: &'static Kind,
    /// The first row.
    pub first: Row,
    /// The last row.
    pub last: Row,
    /// The rows of the final table, at most `FINAL_ROWS`.
    pub rows: Vec<Row>,
    /// The rows the record has for the loop.
    pub total: usize,
    /// How it ended.
    pub end: End,
}

/// The rows of one loop of the step, collected from the record as they come.
#[derive(Debug, Clone)]
pub struct LoopRecord {
    kind: &'static Kind,
    first: Row,
    last: Row,
    /// The first row and the rows picked by the cadence, in order.
    kept: Vec<Row>,
    /// Whether `last` is the newest row of `kept`.
    last_kept: bool,
    total: usize,
    stop: Option<StopReason>,
    /// The order of the stop among the stops of the step.
    stop_seq: Option<u32>,
    /// Keep one picked row in `stride`; doubles each time `kept` is thinned.
    stride: u64,
    /// Picked rows since the last kept one.
    pending: u64,
}

impl LoopRecord {
    /// A loop that starts with `row`. The caller checks that it has one value per field.
    #[must_use]
    pub fn new(kind: &'static Kind, row: Row) -> LoopRecord {
        LoopRecord {
            kind,
            first: row.clone(),
            last: row.clone(),
            kept: vec![row],
            last_kept: true,
            total: 1,
            stop: None,
            stop_seq: None,
            stride: 1,
            pending: 0,
        }
    }

    /// The kind of the rows.
    #[must_use]
    pub fn kind(&self) -> &'static Kind {
        self.kind
    }

    /// True while the loop has no stop.
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.stop.is_none()
    }

    /// Adds a row.
    pub fn push(&mut self, row: Row) {
        self.total += 1;
        let mut keep = false;
        if picked(self.kind, &row, self.kept.last()) {
            self.pending += 1;
            if self.pending >= self.stride {
                self.pending = 0;
                if self.kept.len() >= MAX_KEPT {
                    // Every second row goes, the first stays.
                    let mut i = 0;
                    self.kept.retain(|_| {
                        i += 1;
                        i % 2 == 1
                    });
                    self.stride *= 2;
                }
                keep = true;
            }
        }
        self.last = row.clone();
        self.last_kept = keep;
        if keep {
            self.kept.push(row);
        }
    }

    /// Closes the loop with this reason; `seq` is the order of the stop in the step.
    pub fn stop(&mut self, reason: StopReason, seq: u32) {
        self.stop = Some(reason);
        self.stop_seq = Some(seq);
    }

    /// The order of the stop in the step, `None` while the loop is open.
    #[must_use]
    pub fn stop_seq(&self) -> Option<u32> {
        self.stop_seq
    }

    /// The outcome. `fallback` is the end of a loop that recorded no stop.
    #[must_use]
    pub fn finish(mut self, fallback: End) -> Outcome {
        if !self.last_kept {
            self.kept.push(self.last.clone());
        }
        let rows = final_rows(self.kind, &self.kept)
            .into_iter()
            .cloned()
            .collect();
        Outcome {
            kind: self.kind,
            first: self.first,
            last: self.last,
            rows,
            total: self.total,
            end: self.stop.map_or(fallback, End::Stop),
        }
    }
}

/// What a part of a line is, for the terminal view to style.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// The status glyph.
    Glyph,
    /// The short name of the step.
    Name,
    /// The command; the live line adds the time to it.
    Command,
    /// Text in the default style.
    Plain,
    /// Dim text.
    Dim,
    /// Good: green.
    Good,
    /// Bad: red.
    Bad,
    /// Gave up, or cancelled: yellow.
    Warn,
}

/// A part of a line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seg {
    /// What it is.
    pub role: Role,
    /// Its text.
    pub text: String,
}

fn seg(role: Role, text: impl Into<String>) -> Seg {
    Seg {
        role,
        text: text.into(),
    }
}

fn tone_role(t: Tone) -> Role {
    match t {
        Tone::Good => Role::Good,
        Tone::Bad => Role::Bad,
        Tone::Neutral => Role::Plain,
    }
}

fn value_role(field: &Field, v: f64) -> Role {
    if v.is_finite() {
        tone_role(value_tone(field, v))
    } else {
        Role::Plain
    }
}

/// The change of a relative field in percent of `before`, with its sign: `+0.34`. `—` when it
/// has no meaning.
fn percent(before: f64, after: f64) -> String {
    if !(before.is_finite() && after.is_finite()) || before == 0.0 {
        return "\u{2014}".to_owned();
    }
    let text = fmt_fixed((after - before) / before.abs() * 100.0, 2);
    if text.starts_with('\u{2212}') {
        text
    } else {
        format!("+{text}")
    }
}

/// The parts of one headline figure: `WNS −0.214 → −0.036 ns`, or `area +0.34 %` for a field
/// whose change is shown relative.
fn figure(field: &Field, before: f64, after: f64) -> Vec<Seg> {
    let mut out = vec![seg(Role::Plain, format!("{} ", clean(field.label)))];
    match field.change {
        Change::Relative => {
            let role = match delta(field, before, after).1 {
                Tone::Neutral => Role::Dim,
                t => tone_role(t),
            };
            out.push(seg(role, format!("{} %", percent(before, after))));
        }
        Change::Absolute => {
            out.push(seg(value_role(field, before), shown(field, before)));
            out.push(seg(Role::Plain, " \u{2192} "));
            out.push(seg(value_role(field, after), shown(field, after)));
            if !field.shown_unit.is_empty() {
                out.push(seg(Role::Plain, format!(" {}", clean(field.shown_unit))));
            }
        }
    }
    out
}

/// The end of the line: dim `18 iterations ·` and the stop reason in the colour of its class.
fn end_segs(o: &Outcome) -> Vec<Seg> {
    // The iterations are the iteration number of the last row, not the count of rows.
    let n = o.last.iter;
    let iterations = format!("{} iteration{}", fmt_fixed(f64::from(n), 0), plural(n));
    let (role, text) = match &o.end {
        End::Stop(StopReason::Known(s)) => (
            match s.class {
                StopClass::Reached => Role::Good,
                StopClass::GaveUp => Role::Warn,
                StopClass::Failed => Role::Bad,
            },
            clean(s.text),
        ),
        End::Stop(StopReason::Unknown(code)) => (Role::Warn, clean(code)),
        End::Cancelled => (Role::Warn, "cancelled".to_owned()),
        End::Failed(Some(code)) => (Role::Bad, clean(code)),
        End::Failed(None) => (Role::Bad, "failed".to_owned()),
        End::Open => return vec![seg(Role::Dim, iterations)],
    };
    vec![
        seg(Role::Dim, format!("{iterations} \u{b7}")),
        seg(Role::Plain, " "),
        seg(role, format!("stopped: {text}")),
    ]
}

fn plural(n: u32) -> &'static str {
    if n == 1 { "" } else { "s" }
}

/// The result line of a step that ran a loop, in parts: glyph, step, command, the headline
/// figures from the first to the last row, then the iterations and the stop reason. The summary
/// metrics of the command are not shown.
#[must_use]
pub fn result_segs(step: &str, command: &str, status: StepStatus, o: &Outcome) -> Vec<Seg> {
    let mut out = vec![
        seg(Role::Glyph, status_glyph(status)),
        seg(Role::Plain, " "),
        seg(Role::Name, clean(step)),
        seg(Role::Plain, SEP),
        seg(Role::Command, clean(command)),
    ];
    for i in headline_fields(o.kind) {
        let field = &o.kind.fields[i];
        let (Some(b), Some(a)) = (o.first.values.get(i), o.last.values.get(i)) else {
            continue;
        };
        out.push(seg(Role::Plain, GAP));
        out.extend(figure(field, *b, *a));
    }
    out.push(seg(Role::Plain, GAP));
    out.extend(end_segs(o));
    out
}

/// The text of parts.
#[must_use]
pub fn segs_text(segs: &[Seg]) -> String {
    segs.iter().map(|s| s.text.as_str()).collect()
}

/// The final table: the header, the rows and, when rows were thinned, the note. All lines are
/// dim. Columns are right-aligned, two spaces apart, with no deltas.
#[must_use]
pub fn table_lines(o: &Outcome) -> Vec<String> {
    let kind = o.kind;
    let iter_w = o
        .rows
        .iter()
        .map(|r| r.iter.to_string().len())
        .chain([4])
        .max()
        .unwrap_or(4);
    let cells: Vec<Vec<String>> = o
        .rows
        .iter()
        .map(|r| {
            kind.fields
                .iter()
                .enumerate()
                .map(|(i, f)| shown(f, r.values.get(i).copied().unwrap_or(f64::NAN)))
                .collect()
        })
        .collect();
    let heads: Vec<String> = kind.fields.iter().map(|f| clean(&head_of(f))).collect();
    let widths: Vec<usize> = heads
        .iter()
        .enumerate()
        .map(|(i, h)| {
            cells
                .iter()
                .map(|c| c[i].chars().count())
                .chain([h.chars().count()])
                .max()
                .unwrap_or(0)
        })
        .collect();
    let line = |iter: &str, cols: &[String]| {
        let mut l = format!("{INDENT}{iter:>iter_w$}");
        for (c, w) in cols.iter().zip(&widths) {
            let pad = w.saturating_sub(c.chars().count());
            l.push_str("  ");
            l.push_str(&" ".repeat(pad));
            l.push_str(c);
        }
        l
    };
    let mut out = vec![line("iter", &heads)];
    for (r, c) in o.rows.iter().zip(&cells) {
        out.push(line(&r.iter.to_string(), c));
    }
    if o.rows.len() < o.total {
        // A count of rows does not reach 2^53.
        #[allow(clippy::cast_precision_loss)]
        let total = fmt_fixed(o.total as f64, 0);
        out.push(format!(
            "{INDENT}{} of {total} rows; all of them are in the run record",
            o.rows.len()
        ));
    }
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]
pub(crate) mod fixtures {
    use super::*;
    use sc_api::progress::{Cadence, Detail, Good, Stop, StopClass};

    const fn fld(
        name: &'static str,
        label: &'static str,
        shown_unit: &'static str,
        good: Good,
        below: Option<f64>,
        decimals: u8,
        change: Change,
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
            change,
        }
    }

    static FIELDS: [Field; 4] = [
        fld("wns", "WNS", "ns", Good::Up, Some(0.0), 3, Change::Absolute),
        fld("tns", "TNS", "ns", Good::Up, Some(0.0), 2, Change::Absolute),
        fld(
            "violators",
            "violators",
            "",
            Good::Down,
            None,
            0,
            Change::Absolute,
        ),
        fld(
            "area",
            "area",
            "\u{b5}m\u{b2}",
            Good::Neutral,
            None,
            0,
            Change::Relative,
        ),
    ];
    pub static STOPS: [Stop; 3] = [
        Stop {
            code: "stalled",
            text: "no accepted move in 3 iterations",
            class: StopClass::GaveUp,
        },
        Stop {
            code: "met",
            text: "WNS reached 0",
            class: StopClass::Reached,
        },
        Stop {
            code: "broke",
            text: "the model broke",
            class: StopClass::Failed,
        },
    ];
    pub static REPAIR: Kind = Kind {
        name: "repair",
        fields: &FIELDS,
        headline: &["wns", "tns", "violators", "area"],
        cadence: Cadence {
            every: 5,
            headline_change: None,
        },
        stops: &STOPS,
        detail: Detail::None,
        target: None,
    };

    pub fn rows() -> Vec<Row> {
        [
            (1, [-0.214, -38.20, 1204.0, 1_912_004.0]),
            (5, [-0.098, -6.41, 310.0, 1_916_115.0]),
            (10, [-0.061, -2.77, 122.0, 1_917_640.0]),
            (18, [-0.036, -0.94, 49.0, 1_918_512.0]),
        ]
        .into_iter()
        .map(|(iter, v)| Row {
            iter,
            values: v.to_vec(),
        })
        .collect()
    }

    pub fn outcome(end: End) -> Outcome {
        let mut it = rows().into_iter();
        let mut rec = LoopRecord::new(&REPAIR, it.next().unwrap());
        for r in it {
            rec.push(r);
        }
        rec.finish(end)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]
mod tests {
    use super::fixtures::{REPAIR, STOPS, outcome};
    use super::*;
    use sc_api::progress::{Cadence, Detail};

    fn text(o: &Outcome, status: StepStatus) -> String {
        segs_text(&result_segs("repair", "opt.timing_repair", status, o))
    }

    #[test]
    fn a_stop_is_coloured_by_its_class() {
        for (i, role) in [(0, Role::Warn), (1, Role::Good), (2, Role::Bad)] {
            let o = outcome(End::Stop(StopReason::Known(&STOPS[i])));
            let segs = result_segs("repair", "c", StepStatus::Ok, &o);
            let last = segs.last().unwrap();
            assert_eq!(last.role, role, "{}", last.text);
            assert_eq!(last.text, format!("stopped: {}", STOPS[i].text));
        }
        let o = outcome(End::Stop(StopReason::unknown("odd")));
        let last = result_segs("r", "c", StepStatus::Ok, &o).pop().unwrap();
        assert_eq!(
            (last.role, last.text.as_str()),
            (Role::Warn, "stopped: odd")
        );
        let o = outcome(End::Failed(Some("OPT0042".into())));
        let last = result_segs("r", "c", StepStatus::Failed, &o).pop().unwrap();
        assert_eq!(
            (last.role, last.text.as_str()),
            (Role::Bad, "stopped: OPT0042")
        );
        let o = outcome(End::Cancelled);
        let last = result_segs("r", "c", StepStatus::Failed, &o).pop().unwrap();
        assert_eq!(
            (last.role, last.text.as_str()),
            (Role::Warn, "stopped: cancelled")
        );
    }

    #[test]
    fn a_loop_with_no_stop_says_only_the_iterations() {
        let o = outcome(End::Open);
        assert!(text(&o, StepStatus::Ok).ends_with("area +0.34 %   18 iterations"));
    }

    #[test]
    fn values_follow_their_tone_and_a_neutral_change_is_dim() {
        let o = outcome(End::Open);
        let segs = result_segs("repair", "c", StepStatus::Ok, &o);
        let role_of = |t: &str| segs.iter().find(|s| s.text == t).unwrap().role;
        assert_eq!(role_of("\u{2212}0.214"), Role::Bad);
        assert_eq!(role_of("\u{2212}0.036"), Role::Bad);
        assert_eq!(role_of("1 204"), Role::Plain, "no bound: neutral");
        assert_eq!(role_of("+0.34 %"), Role::Dim);
    }

    #[test]
    fn a_relative_change_has_a_sign_and_a_guard() {
        assert_eq!(percent(100.0, 90.0), "\u{2212}10.00");
        assert_eq!(percent(100.0, 100.0), "+0.00");
        assert_eq!(percent(0.0, 5.0), "\u{2014}");
        assert_eq!(percent(f64::NAN, 5.0), "\u{2014}");
    }

    #[test]
    fn one_iteration_is_singular() {
        let rec = LoopRecord::new(
            &REPAIR,
            Row {
                iter: 1,
                values: vec![0.0; 4],
            },
        );
        let o = rec.finish(End::Open);
        assert!(text(&o, StepStatus::Ok).ends_with("1 iteration"));
    }

    fn lcg(seed: &mut u64) -> f64 {
        *seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        // 31 bits fit an f64 exactly.
        f64::from(u32::try_from(*seed >> 33).unwrap()) / 2_147_483_648.0
    }

    #[test]
    fn the_collector_keeps_what_final_rows_would_pick() {
        static KIND: Kind = Kind {
            cadence: Cadence {
                every: 7,
                headline_change: Some(0.4),
            },
            detail: Detail::None,
            ..REPAIR
        };
        let mut seed = 1;
        let all: Vec<Row> = (1..=500)
            .map(|iter| Row {
                iter,
                values: vec![lcg(&mut seed), 0.0, 0.0, 0.0],
            })
            .collect();
        let mut rec = LoopRecord::new(&KIND, all[0].clone());
        for r in &all[1..] {
            rec.push(r.clone());
        }
        let o = rec.finish(End::Open);
        let want: Vec<Row> = final_rows(&KIND, &all).into_iter().cloned().collect();
        assert_eq!(o.rows, want);
        assert_eq!(o.total, 500);
        assert_eq!(o.last, all[499]);
    }

    #[test]
    fn the_collector_is_bounded_and_keeps_the_last_row() {
        static KIND: Kind = Kind {
            cadence: Cadence {
                every: 1,
                headline_change: None,
            },
            ..REPAIR
        };
        let n = u32::try_from(MAX_KEPT).unwrap() + 100;
        let mut rec = LoopRecord::new(
            &KIND,
            Row {
                iter: 0,
                values: vec![0.0; 4],
            },
        );
        for iter in 1..=n {
            rec.push(Row {
                iter,
                values: vec![0.0; 4],
            });
        }
        assert!(rec.kept.len() <= MAX_KEPT + 1);
        let o = rec.finish(End::Open);
        assert_eq!(o.total, n as usize + 1);
        assert_eq!(o.rows.first().unwrap().iter, 0);
        assert_eq!(o.rows.last().unwrap().iter, n);
        assert_eq!(o.rows.len(), crate::loopview::FINAL_ROWS);
    }

    #[test]
    fn thinning_keeps_rows_from_the_whole_loop() {
        static KIND: Kind = Kind {
            cadence: Cadence {
                every: 1,
                headline_change: None,
            },
            ..REPAIR
        };
        assert_eq!(MAX_KEPT, 4096);
        let n = u32::try_from(MAX_KEPT).unwrap() * 3;
        let row = |iter| Row {
            iter,
            values: vec![0.0; 4],
        };
        let mut rec = LoopRecord::new(&KIND, row(0));
        for iter in 1..n {
            rec.push(row(iter));
        }
        assert!(rec.kept.len() <= MAX_KEPT, "{}", rec.kept.len());
        let o = rec.finish(End::Open);
        assert_eq!(o.total, n as usize);
        let iters: Vec<u32> = o.rows.iter().map(|r| r.iter).collect();
        assert_eq!(iters[0], 0);
        assert_eq!(*iters.last().unwrap(), n - 1);
        for third in 0..3 {
            let (lo, hi) = (n / 3 * third, n / 3 * (third + 1));
            assert!(
                iters.iter().any(|i| (lo..hi).contains(i) && *i != 0),
                "no row in the third {third}: {iters:?}"
            );
        }
    }
}
