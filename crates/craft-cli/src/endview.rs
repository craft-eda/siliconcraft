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

use craft_api::event::StepStatus;
use craft_api::progress::{Change, Field, Kind, StopClass};

use crate::loopview::{
    Col, Row, StopReason, Tone, columns, delta, final_rows, group_text, head_of, headline_fields,
    picked, shown, target_tone, value_tone,
};
use crate::plain::{SEP, clean, fmt_fixed, status_glyph};

/// The most rows a [`LoopRecord`] keeps, besides the last row. Memory is bounded by it.
pub const MAX_KEPT: usize = 4_096;
/// The indent of the final table and of its note.
const INDENT: &str = "    ";
/// The spaces between the parts of the result line after the command.
const GAP: &str = "   ";
/// The spaces between the columns of the final table.
const COL_GAP: &str = "   ";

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
    /// The rows the record has for the loop. A row with the iteration of the one before it
    /// replaces it (the figures of the end after the last round).
    pub total: usize,
    /// How it ended.
    pub end: End,
    /// The value of the target of this run, as the last row says; the kind's holds when none.
    pub target: Option<f64>,
}

impl Outcome {
    /// The target of the loop: its field and the value of this run.
    #[must_use]
    pub fn target(&self) -> Option<(&'static str, f64)> {
        self.kind
            .target
            .map(|(name, value)| (name, self.target.unwrap_or(value)))
    }
}

/// The rows of one loop of the step, collected from the record as they come.
#[derive(Debug, Clone)]
pub struct LoopRecord {
    kind: &'static Kind,
    /// How many loops of the step were open when this one started (0 is the outermost).
    depth: u8,
    first: Row,
    last: Row,
    /// The target the newest row carried.
    target: Option<f64>,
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
    /// A loop of this depth that starts with `row`. The caller checks that it has one value per
    /// field.
    #[must_use]
    pub fn new(kind: &'static Kind, row: Row, depth: u8) -> LoopRecord {
        LoopRecord {
            kind,
            depth,
            first: row.clone(),
            last: row.clone(),
            target: None,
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

    /// How many loops of the step were open when the loop started.
    #[must_use]
    pub fn depth(&self) -> u8 {
        self.depth
    }

    /// True while the loop has no stop.
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.stop.is_none()
    }

    /// Says that the newest row carried the `target` of its run.
    pub fn set_target(&mut self, target: Option<f64>) {
        self.target = target;
    }

    /// Adds a row. A row with the iteration of the row before it replaces that row: a loop that
    /// ends with figures that differ from its last round (a placement that took rounds back)
    /// sends them as one more row of the same iteration.
    pub fn push(&mut self, row: Row) {
        if row.iter == self.last.iter {
            if self.total == 1 {
                // The baseline stays: the result line is the change from it to this row.
                *self = LoopRecord {
                    first: self.first.clone(),
                    stop: self.stop.take(),
                    stop_seq: self.stop_seq,
                    ..LoopRecord::new(self.kind, row, self.depth)
                };
                return;
            }
            if self.last_kept {
                self.kept.pop();
            }
            self.total -= 1;
        }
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
            target: self.target,
        }
    }
}

/// The loop the result line of a step is about: the outermost one (the least depth). Among
/// loops of that depth, the one that stopped last. On a failed or cancelled step (`failed`) a
/// loop that is still open comes first, since the step ended inside it. With no stop at all
/// the one that opened first. `None` for no loops.
///
/// An inner loop that ends before the outer loop has a row has the depth of the outer one (see
/// the stream), so the depth alone does not decide.
#[must_use]
pub fn headline_index(loops: &[LoopRecord], failed: bool) -> Option<usize> {
    let least = loops.iter().map(LoopRecord::depth).min()?;
    loops
        .iter()
        .enumerate()
        .filter(|(_, l)| l.depth == least)
        .max_by_key(|(i, l)| {
            (
                failed && l.stop_seq().is_none(),
                l.stop_seq(),
                std::cmp::Reverse(*i),
            )
        })
        .map(|(i, _)| i)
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

fn value_role(field: &Field, target: Option<(&str, f64)>, v: f64) -> Role {
    if let Some(t) = target_tone(field, target, v) {
        tone_role(t)
    } else if v.is_finite() {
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
fn figure(field: &Field, target: Option<(&str, f64)>, before: f64, after: f64) -> Vec<Seg> {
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
            out.push(seg(value_role(field, target, before), shown(field, before)));
            out.push(seg(Role::Plain, " \u{2192} "));
            out.push(seg(value_role(field, target, after), shown(field, after)));
            if !field.shown_unit.is_empty() {
                out.push(seg(Role::Plain, format!(" {}", clean(field.shown_unit))));
            }
        }
    }
    out
}

/// The end of the line: dim `18 iterations ·` and the stop reason in the colour of its class.
fn end_segs(o: &Outcome) -> Vec<Seg> {
    // The iterations are the iteration number of the last row: the start is row 0 and does not
    // count, and a row that repeats an iteration (the figures after the placement) is no new one.
    let n = o.last.iter as usize;
    let iterations = format!("{} iteration{}", count(n), plural(n));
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

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

/// A count of rows as text; it does not reach 2^53.
#[allow(clippy::cast_precision_loss)]
fn count(n: usize) -> String {
    fmt_fixed(n as f64, 0)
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
        out.extend(figure(field, o.target(), *b, *a));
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
/// dim. Columns are right-aligned, three spaces apart, with no deltas. The fields of a group
/// make one left-aligned text cell headed by the group name; fields that are not in the final
/// table are left out.
#[must_use]
pub fn table_lines(o: &Outcome) -> Vec<String> {
    let kind = o.kind;
    let cols = columns(kind, true);
    let iter_w = o
        .rows
        .iter()
        .map(|r| r.iter.to_string().len())
        .chain([4])
        .max()
        .unwrap_or(4);
    let head = |c: &Col| match c {
        Col::Field(i) => clean(&head_of(&kind.fields[*i])),
        Col::Group { name, .. } => clean(name),
    };
    let cell = |c: &Col, r: &Row| match c {
        Col::Field(i) => shown(
            &kind.fields[*i],
            r.values.get(*i).copied().unwrap_or(f64::NAN),
        ),
        Col::Group { fields, .. } => clean(&group_text(kind, fields, &r.values)),
    };
    let heads: Vec<String> = cols.iter().map(head).collect();
    let cells: Vec<Vec<String>> = o
        .rows
        .iter()
        .map(|r| cols.iter().map(|c| cell(c, r)).collect())
        .collect();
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
    let line = |iter: &str, texts: &[String]| {
        let mut l = format!("{INDENT}{iter:>iter_w$}");
        for ((c, w), col) in texts.iter().zip(&widths).zip(&cols) {
            let pad = " ".repeat(w.saturating_sub(c.chars().count()));
            l.push_str(COL_GAP);
            match col {
                Col::Field(_) => {
                    l.push_str(&pad);
                    l.push_str(c);
                }
                Col::Group { .. } => {
                    l.push_str(c);
                    l.push_str(&pad);
                }
            }
        }
        l.truncate(l.trim_end().len());
        l
    };
    let mut out = vec![line("iter", &heads)];
    for (r, c) in o.rows.iter().zip(&cells) {
        out.push(line(&r.iter.to_string(), c));
    }
    if o.rows.len() < o.total {
        out.push(format!(
            "{INDENT}{} of {} rows; all of them are in the run record",
            o.rows.len(),
            count(o.total)
        ));
    }
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]
pub(crate) mod fixtures {
    use super::*;
    use craft_api::progress::{Cadence, Detail, Good, Stop, StopClass};

    #[allow(clippy::too_many_arguments)]
    const fn fld(
        name: &'static str,
        label: &'static str,
        shown_unit: &'static str,
        good: Good,
        below: Option<f64>,
        decimals: u8,
        change: Change,
        group: Option<&'static str>,
        final_table: bool,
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
            group,
            final_table,
            sci: false,
        }
    }

    const fn count(name: &'static str, group: Option<&'static str>) -> Field {
        fld(
            name,
            name,
            "",
            Good::Neutral,
            None,
            0,
            Change::Absolute,
            group,
            true,
        )
    }

    /// The fields of the timing repair of the mockup: `accepted`, the four headline figures,
    /// the moves as a group, and a `step` that only the live table shows.
    pub static FIELDS: [Field; 9] = [
        count("accepted", None),
        fld(
            "wns",
            "WNS",
            "ns",
            Good::Up,
            Some(0.0),
            3,
            Change::Absolute,
            None,
            true,
        ),
        fld(
            "tns",
            "TNS",
            "ns",
            Good::Up,
            Some(0.0),
            2,
            Change::Absolute,
            None,
            true,
        ),
        fld(
            "violators",
            "violators",
            "",
            Good::Down,
            None,
            0,
            Change::Absolute,
            None,
            true,
        ),
        fld(
            "area",
            "area",
            "\u{b5}m\u{b2}",
            Good::Neutral,
            None,
            0,
            Change::Relative,
            None,
            true,
        ),
        count("resize", Some("moves")),
        count("buffer", Some("moves")),
        count("swap", Some("moves")),
        fld(
            "step",
            "step",
            "",
            Good::Neutral,
            None,
            3,
            Change::Absolute,
            None,
            false,
        ),
    ];
    pub static STOPS: [Stop; 3] = [
        Stop {
            code: "fix_rate",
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
    /// The cadence picks a row where a headline figure moved by 0.05, so a loop that holds its
    /// values between the rows of the mockup shows exactly those rows.
    pub static REPAIR: Kind = Kind {
        name: "repair",
        fields: &FIELDS,
        headline: &["wns", "tns", "violators", "area"],
        cadence: Cadence {
            every: 0,
            headline_change: Some(0.05),
        },
        stops: &STOPS,
        detail: Detail::None,
        target: None,
    };

    /// The values of iteration `iter` of an 18 iteration loop that holds its values from the
    /// rows 1, 5, 10 and 18 of the mockup until the next one.
    pub fn values_at(iter: u32) -> Vec<f64> {
        let (acc, wns, tns, viol, area, moves, step) = match iter {
            0..=4 => (
                412.0,
                -0.214,
                -38.20,
                1204.0,
                1_912_004.0,
                [301.0, 104.0, 7.0],
                0.012,
            ),
            5..=9 => (
                188.0,
                -0.098,
                -6.41,
                310.0,
                1_916_115.0,
                [140.0, 45.0, 3.0],
                0.010,
            ),
            10..=17 => (
                71.0,
                -0.061,
                -2.77,
                122.0,
                1_917_640.0,
                [52.0, 19.0, 0.0],
                0.008,
            ),
            _ => (
                12.0,
                -0.036,
                -0.94,
                49.0,
                1_918_512.0,
                [9.0, 3.0, 0.0],
                0.004,
            ),
        };
        vec![
            acc, wns, tns, viol, area, moves[0], moves[1], moves[2], step,
        ]
    }

    /// The rows 1 to `last` of the loop.
    pub fn rows_to(last: u32) -> Vec<Row> {
        (1..=last)
            .map(|iter| Row {
                iter,
                values: values_at(iter),
            })
            .collect()
    }

    pub fn rows() -> Vec<Row> {
        rows_to(18)
    }

    pub fn record(rows: Vec<Row>, depth: u8) -> LoopRecord {
        let mut it = rows.into_iter();
        let mut rec = LoopRecord::new(&REPAIR, it.next().unwrap(), depth);
        for r in it {
            rec.push(r);
        }
        rec
    }

    pub fn outcome(end: End) -> Outcome {
        record(rows(), 0).finish(end)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]
mod tests {
    use super::fixtures::{REPAIR, STOPS, outcome, record, rows_to, values_at};
    use super::*;
    use craft_api::progress::{Cadence, Detail};

    /// The record of a global placement loop from `first` to `last` overflow, with the target
    /// the last row carries.
    fn global_outcome(first: f64, last: f64, target: Option<f64>) -> Outcome {
        let k = craft_api::progress::place_global_iter();
        let row = |iter: u32, overflow: f64| Row {
            iter,
            values: vec![overflow, 100_000.0, 1.0e-4, 0.1],
        };
        let mut rec = LoopRecord::new(k, row(0, first), 0);
        rec.push(row(1, last));
        rec.set_target(target);
        rec.finish(End::Open)
    }

    fn role_of_text(o: &Outcome, text: &str) -> Role {
        result_segs("global", "place.global", StepStatus::Ok, o)
            .into_iter()
            .find(|s| s.text == text)
            .unwrap_or_else(|| panic!("no segment {text}"))
            .role
    }

    #[test]
    fn the_overflow_is_red_above_the_target_of_the_run_and_green_at_or_below() {
        // The kind's target is 0.1.
        let o = global_outcome(0.941, 0.099, None);
        assert_eq!(role_of_text(&o, "0.941"), Role::Bad);
        assert_eq!(role_of_text(&o, "0.099"), Role::Good);
        let o = global_outcome(0.941, 0.100, None);
        assert_eq!(role_of_text(&o, "0.100"), Role::Good, "at the target");
        // The row carries 0.25: 0.2 is at the target of its run.
        let o = global_outcome(0.941, 0.2, Some(0.25));
        assert_eq!(role_of_text(&o, "0.200"), Role::Good);
        assert_eq!(role_of_text(&o, "0.941"), Role::Bad);
        // A field that is not the target field keeps the bounds of the field: neutral here.
        assert_eq!(role_of_text(&o, "100.00"), Role::Plain);
    }

    fn text(o: &Outcome, status: StepStatus) -> String {
        segs_text(&result_segs("repair", "opt.timing_repair", status, o))
    }

    /// The result line of section 2 of the mockup.
    const RESULT: &str = "\u{2713} repair  opt.timing_repair   WNS \u{2212}0.214 \u{2192} \u{2212}0.036 ns   TNS \u{2212}38.20 \u{2192} \u{2212}0.94 ns   violators 1 204 \u{2192} 49   area +0.34 %   18 iterations \u{b7} stopped: no accepted move in 3 iterations";

    #[test]
    fn the_result_line_is_the_mockup_line() {
        let o = outcome(End::Stop(StopReason::Known(&STOPS[0])));
        assert_eq!(text(&o, StepStatus::Ok), RESULT);
    }

    #[test]
    fn the_final_table_is_the_mockup_table() {
        let o = outcome(End::Stop(StopReason::Known(&STOPS[0])));
        assert_eq!(
            table_lines(&o),
            [
                "    iter   accepted   WNS ns   TNS ns   violators    area \u{b5}m\u{b2}   moves",
                "       1        412   \u{2212}0.214   \u{2212}38.20       1 204   1 912 004   resize 301 \u{b7} buffer 104 \u{b7} swap 7",
                "       5        188   \u{2212}0.098    \u{2212}6.41         310   1 916 115   resize 140 \u{b7} buffer 45 \u{b7} swap 3",
                "      10         71   \u{2212}0.061    \u{2212}2.77         122   1 917 640   resize 52 \u{b7} buffer 19",
                "      18         12   \u{2212}0.036    \u{2212}0.94          49   1 918 512   resize 9 \u{b7} buffer 3",
                "    4 of 18 rows; all of them are in the run record",
            ]
        );
    }

    #[test]
    fn a_group_with_no_value_leaves_an_empty_cell_and_no_trailing_space() {
        let mut rows = rows_to(18);
        for r in &mut rows {
            r.values[5..8].fill(0.0);
        }
        let mut it = rows.into_iter();
        let mut rec = LoopRecord::new(&REPAIR, it.next().unwrap(), 0);
        for r in it {
            rec.push(r);
        }
        let lines = table_lines(&rec.finish(End::Open));
        assert!(lines[1].ends_with("1 912 004"), "{:?}", lines[1]);
        assert!(lines.iter().all(|l| l.trim_end() == l));
    }

    #[test]
    fn the_iterations_are_the_number_of_the_last_row_and_the_baseline_does_not_count() {
        // Three rows, the last is iteration 18.
        let rows: Vec<Row> = [1, 9, 18]
            .into_iter()
            .map(|iter| Row {
                iter,
                values: values_at(iter),
            })
            .collect();
        let o = record(rows, 0).finish(End::Open);
        assert!(text(&o, StepStatus::Ok).ends_with("area +0.34 %   18 iterations"));
    }

    #[test]
    fn a_row_that_repeats_an_iteration_replaces_the_one_before_it() {
        let rows: Vec<Row> = [0, 1, 2, 2]
            .into_iter()
            .enumerate()
            .map(|(k, iter)| Row {
                iter,
                values: values_at(iter + u32::from(k == 3) * 10),
            })
            .collect();
        let mut rec = LoopRecord::new(&REPAIR, rows[0].clone(), 0);
        for r in &rows[1..] {
            rec.push(r.clone());
        }
        let o = rec.finish(End::Open);
        assert_eq!(o.total, 3, "the repeated row is no new row");
        assert_eq!(o.last, rows[3]);
        let iters: Vec<u32> = o.rows.iter().map(|r| r.iter).collect();
        assert_eq!(
            iters,
            [0, 2],
            "the table shows the final figures of iteration 2 once"
        );
        assert_eq!(o.rows.last().unwrap(), &rows[3]);
        assert!(text(&o, StepStatus::Ok).ends_with("2 iterations"));
        // The same when the first row is replaced.
        let mut rec = LoopRecord::new(&REPAIR, rows[0].clone(), 0);
        rec.push(Row {
            iter: 0,
            values: values_at(5),
        });
        let o = rec.finish(End::Open);
        assert_eq!((o.total, o.first.values.clone()), (1, values_at(0)));
        assert_eq!(o.last.values, values_at(5));
    }

    #[test]
    fn an_end_row_after_a_lone_baseline_keeps_the_baseline_for_the_change() {
        // A buffering loop with no round: the baseline row 0, then the end row at iteration
        // 0 with other figures.
        let mut rec = LoopRecord::new(
            &REPAIR,
            Row {
                iter: 0,
                values: values_at(0),
            },
            0,
        );
        rec.push(Row {
            iter: 0,
            values: values_at(5),
        });
        let o = rec.finish(End::Open);
        let t = text(&o, StepStatus::Ok);
        assert!(
            t.contains("WNS \u{2212}0.214 \u{2192} \u{2212}0.098 ns"),
            "{t}"
        );
        assert!(t.contains("area +0.22 %"), "{t}");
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
        let rec = record(rows_to(1), 0);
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

    /// A row of nine values whose WNS (the headline) is `wns`.
    fn wns_row(iter: u32, wns: f64) -> Row {
        let mut values = vec![0.0; 9];
        values[1] = wns;
        Row { iter, values }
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
            .map(|iter| wns_row(iter, lcg(&mut seed)))
            .collect();
        let mut rec = LoopRecord::new(&KIND, all[0].clone(), 0);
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
        let mut rec = LoopRecord::new(&KIND, wns_row(0, 0.0), 0);
        for iter in 1..=n {
            rec.push(wns_row(iter, 0.0));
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
        let mut rec = LoopRecord::new(&KIND, wns_row(0, 0.0), 0);
        for iter in 1..n {
            rec.push(wns_row(iter, 0.0));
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

    /// A loop of the given depth with `n` rows; `stop` is the order of its stop.
    fn loop_of(depth: u8, n: u32, stop: Option<u32>) -> LoopRecord {
        let mut rec = record(rows_to(n), depth);
        if let Some(seq) = stop {
            rec.stop(StopReason::Known(&STOPS[0]), seq);
        }
        rec
    }

    #[test]
    fn the_headline_is_the_outermost_loop() {
        // Take_rows order: an inner loop first (depth 0, as the outer has no row yet), the
        // outer loop, then two inner loops (depth 1) that stopped before the outer one.
        let loops = [
            loop_of(0, 2, Some(1)),
            loop_of(0, 3, Some(4)),
            loop_of(1, 2, Some(2)),
            loop_of(1, 2, Some(3)),
        ];
        assert_eq!(headline_index(&loops, false), Some(1));
        assert_eq!(
            headline_index(&loops[2..], false),
            Some(1),
            "deeper: last stop"
        );
        assert_eq!(headline_index(&[], false), None);
    }

    #[test]
    fn a_failed_step_names_the_outer_loop_that_is_still_open() {
        let loops = [
            loop_of(0, 2, Some(1)),
            loop_of(0, 3, None),
            loop_of(1, 2, Some(2)),
        ];
        assert_eq!(headline_index(&loops, true), Some(1), "the open outer loop");
        assert_eq!(
            headline_index(&loops, false),
            Some(0),
            "an ok step: the one that stopped"
        );
        let none = [loop_of(1, 2, None), loop_of(1, 5, None)];
        assert_eq!(
            headline_index(&none, true),
            Some(0),
            "the first that opened"
        );
    }
}
