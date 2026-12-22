//! One path as text.
//!
//! The layout is our own, in the shape of the classic static-timing path report (header,
//! table of points, launch, capture and footer):
//!
//! ```text
//! Startpoint: u_ff1 (rising edge-triggered flip-flop clocked by clk)
//! Endpoint: u_ff2 (rising edge-triggered flip-flop clocked by clk)
//! Scenario: 0
//! Path Group: clk
//! Path Type: max
//!
//! Point                          Slew     Incr     Path
//! ----------------------------------------------------
//! clock clk (rise edge)                   0.00     0.00
//! ...
//! ```
//!
//! The columns are `Fanout` and `Cap` when switched on, then `Slew`, `Incr` and `Path`; a
//! rising or falling marker follows `Path`. There is no `Derate` column: the timer has no
//! derating. The `Path` column of a pin is its exact arrival; the rows of the clock side add
//! their increments in order, so a displayed sum can differ from the displayed parts in the last
//! digit.

#![allow(
    clippy::many_single_char_names,
    reason = "p is the path, o the options, l and c its sides, d the digits, t a time"
)]

use std::fmt::Write as _;

use super::ReportOpts;
use crate::checks::EndKind;
use crate::checks::flop::CheckLabel;
use crate::path::{Path, PointKind, StartKind};
use crate::types::{El, Rf};

/// The least width of a number column, without the space before it. A column is wider when a
/// number needs it, so the columns always line up.
const MIN_COL: usize = 8;

/// `x` with `digits` decimals; a value that rounds to zero has no sign.
#[must_use]
pub fn number(x: f64, digits: u32) -> String {
    let s = format!("{x:.p$}", p = digits as usize);
    match s.strip_prefix('-') {
        Some(rest) if rest.chars().all(|c| c == '0' || c == '.') => rest.to_owned(),
        _ => s,
    }
}

fn edge_word(rf: Rf) -> &'static str {
    match rf {
        Rf::Rise => "rise",
        Rf::Fall => "fall",
    }
}

fn trigger_word(rf: Rf) -> &'static str {
    match rf {
        Rf::Rise => "rising",
        Rf::Fall => "falling",
    }
}

/// One row of the table.
#[derive(Default)]
struct Row {
    desc: String,
    fanout: Option<u32>,
    cap: Option<f64>,
    slew: Option<f64>,
    incr: Option<f64>,
    path: Option<f64>,
    marker: Option<Rf>,
}

impl Row {
    fn timed(desc: impl Into<String>, incr: Option<f64>, path: f64) -> Row {
        Row {
            desc: desc.into(),
            incr,
            path: Some(path),
            ..Row::default()
        }
    }
}

fn describe_start(p: &Path) -> String {
    let l = &p.launch;
    match l.kind {
        StartKind::Boundary => format!("block boundary clocked by {}", l.clock_name),
        StartKind::InputPort => format!("input port clocked by {}", l.clock_name),
        StartKind::Register(e) => format!(
            "{} edge-triggered flip-flop clocked by {}",
            trigger_word(e),
            l.clock_name
        ),
        StartKind::ClockData => format!("clock network output clocked by {}", l.clock_name),
        StartKind::LatchBorrow => format!(
            "level-sensitive latch clocked by {}, time borrowed",
            l.clock_name
        ),
    }
}

fn describe_end(p: &Path) -> String {
    let Some(c) = &p.capture else {
        return "no check of its own".to_owned();
    };
    match c.kind {
        EndKind::Output => format!("output port clocked by {}", c.clock_name),
        EndKind::FlopD => format!(
            "{} edge-triggered flip-flop clocked by {}",
            trigger_word(c.capture.pin_edge),
            c.clock_name
        ),
        EndKind::LatchD => format!("level-sensitive latch clocked by {}", c.clock_name),
        EndKind::IcgEnable => format!("clock gating enable clocked by {}", c.clock_name),
        EndKind::AsyncPin => format!("asynchronous clear or preset clocked by {}", c.clock_name),
        EndKind::Boundary => format!("block boundary, required time of clock {}", c.clock_name),
    }
}

/// The row of the clock network delay: propagated or ideal.
fn network_row(propagated: bool) -> &'static str {
    if propagated {
        "clock network delay (propagated)"
    } else {
        "clock network delay (ideal)"
    }
}

/// The rows of the table in order.
fn rows(p: &Path, o: ReportOpts) -> Vec<Row> {
    let mut rows = Vec::new();
    let l = &p.launch;
    let mut t = l.clock_time;
    rows.push(Row::timed(
        format!("clock {} ({} edge)", l.clock_name, edge_word(l.edge)),
        Some(t),
        t,
    ));
    t += l.latency;
    if l.kind == crate::path::StartKind::Boundary {
        rows.push(Row::timed(
            "arrival from the other side of the block boundary",
            Some(l.latency),
            t,
        ));
    } else {
        rows.push(Row::timed(network_row(l.propagated), Some(l.latency), t));
    }
    if let Some(e) = l.ext_delay {
        t += e;
        rows.push(Row::timed("input external delay", Some(e), t));
    }
    if let Some(b) = l.borrow {
        t += b;
        rows.push(Row::timed("time borrowed", Some(b), t));
    }
    for (i, pt) in p.points.iter().enumerate() {
        if pt.kind == PointKind::Net {
            if o.nets {
                rows.push(Row {
                    desc: format!("{} (net)", pt.name),
                    path: Some(pt.at),
                    ..Row::default()
                });
            }
            continue;
        }
        let what = match (&pt.cell, i) {
            (Some(c), _) => c.clone(),
            (None, 0) => "in".to_owned(),
            (None, _) => "out".to_owned(),
        };
        rows.push(Row {
            desc: format!("{} ({what})", pt.name),
            fanout: pt.fanout,
            cap: pt.cap,
            slew: Some(pt.slew),
            incr: Some(pt.incr),
            path: Some(pt.at),
            marker: Some(pt.rf),
        });
    }
    rows.push(Row::timed("data arrival time", None, p.arrival));
    if let Some(info) = p
        .capture
        .as_ref()
        .filter(|i| i.capture.label == CheckLabel::Boundary)
    {
        rows.push(Row::timed(
            "required time from the other side of the block boundary",
            None,
            info.capture.required,
        ));
    } else if let Some(info) = &p.capture {
        let c = &info.capture;
        let mut t = c.edge_time;
        rows.push(Row::timed(
            format!("clock {} ({} edge)", info.clock_name, edge_word(c.edge)),
            Some(t),
            t,
        ));
        t += c.latency;
        rows.push(Row::timed(network_row(info.propagated), Some(c.latency), t));
        if c.label != CheckLabel::TimeBorrowed {
            t += c.unc_delta;
            rows.push(Row::timed("clock uncertainty", Some(c.unc_delta), t));
        }
        t += c.check_delta;
        let label = match c.label {
            CheckLabel::LibSetup => "library setup time",
            CheckLabel::LibHold => "library hold time",
            CheckLabel::LibRecovery => "library recovery time",
            CheckLabel::LibRemoval => "library removal time",
            CheckLabel::OutputDelay => "output external delay",
            CheckLabel::TimeBorrowed => "time borrowed from endpoint",
            CheckLabel::MaxDelay => "maximum delay, no capture clock",
            CheckLabel::Boundary => "required time of the block boundary",
        };
        rows.push(Row::timed(label, Some(c.check_delta), t));
    }
    rows.push(Row::timed("data required time", None, p.required));
    rows
}

/// The text of one path.
#[must_use]
#[allow(clippy::too_many_lines, reason = "the header, the table, the footer")]
pub fn path_text(p: &Path, o: &ReportOpts) -> String {
    let d = o.digits;
    let rows = rows(p, *o);
    let mut cols: Vec<&str> = Vec::new();
    if o.fanout {
        cols.push("Fanout");
    }
    if o.cap {
        cols.push("Cap");
    }
    cols.extend(["Slew", "Incr", "Path"]);
    let width = rows
        .iter()
        .map(|r| r.desc.len())
        .chain([
            "Point".len(),
            "data required time".len(),
            "data arrival time".len(),
        ])
        .max()
        .unwrap_or(0);
    let mut widest = MIN_COL;
    for r in &rows {
        for x in [r.cap, r.slew, r.incr, r.path].into_iter().flatten() {
            widest = widest.max(number(x, d).len());
        }
    }
    for x in [p.required, -p.arrival, p.arrival, -p.required, p.slack] {
        widest = widest.max(number(x, d).len());
    }
    let col = widest;
    let total = width + cols.len() * (col + 1) + 2;
    let sep = "-".repeat(total);
    let mut out = String::new();
    let _ = writeln!(out, "Startpoint: {} ({})", p.launch.name, describe_start(p));
    let end = p
        .capture
        .as_ref()
        .map_or(p.endpoint_name.as_str(), |c| c.name.as_str());
    let _ = writeln!(out, "Endpoint: {end} ({})", describe_end(p));
    let _ = writeln!(out, "Scenario: {}", p.scenario.as_deref().unwrap_or("0"));
    let _ = writeln!(
        out,
        "Path Group: {}",
        p.capture.as_ref().map_or("none", |c| c.clock_name.as_str())
    );
    let _ = writeln!(
        out,
        "Path Type: {}",
        if p.el == El::Late { "max" } else { "min" }
    );
    if !p.estimated.is_empty() {
        let _ = writeln!(
            out,
            "Estimated macro views: {} (timing through them is a model estimate)",
            p.estimated.join(", ")
        );
    }
    out.push('\n');
    let mut head = format!("{:<width$}", "Point");
    for c in &cols {
        let _ = write!(head, " {c:>col$}");
    }
    let _ = writeln!(out, "{}", head.trim_end());
    let _ = writeln!(out, "{sep}");
    let line = |out: &mut String, r: &Row| {
        let mut s = format!("{:<width$}", r.desc);
        let mut cell = |v: Option<String>| {
            let _ = write!(s, " {:>col$}", v.unwrap_or_default());
        };
        if o.fanout {
            cell(r.fanout.map(|f| f.to_string()));
        }
        if o.cap {
            cell(r.cap.map(|c| number(c, d)));
        }
        cell(r.slew.map(|c| number(c, d)));
        cell(r.incr.map(|c| number(c, d)));
        cell(r.path.map(|c| number(c, d)));
        match r.marker {
            Some(Rf::Rise) => s.push_str(" ^"),
            Some(Rf::Fall) => s.push_str(" v"),
            None => {}
        }
        let _ = writeln!(out, "{}", s.trim_end());
    };
    for r in &rows {
        line(&mut out, r);
    }
    // The footer: required and arrival, then their difference.
    let (first, second) = if p.el == El::Late {
        (
            ("data required time", p.required),
            ("data arrival time", -p.arrival),
        )
    } else {
        (
            ("data arrival time", p.arrival),
            ("data required time", -p.required),
        )
    };
    let _ = writeln!(out, "{sep}");
    line(&mut out, &Row::timed(first.0, None, first.1));
    line(&mut out, &Row::timed(second.0, None, second.1));
    let _ = writeln!(out, "{sep}");
    let verdict = if p.slack >= 0.0 { "MET" } else { "VIOLATED" };
    line(
        &mut out,
        &Row::timed(format!("slack ({verdict})"), None, p.slack),
    );
    out
}

/// The text of several paths, one after the other, with an empty line between.
#[must_use]
pub fn paths_text(paths: &[Path], opts: &ReportOpts) -> String {
    paths
        .iter()
        .map(|p| path_text(p, opts))
        .collect::<Vec<_>>()
        .join("\n")
}
