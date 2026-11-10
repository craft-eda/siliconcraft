//! One path as the Path Inspector shows it: the rows of its table, the launch and capture
//! timeline on one time axis, the text that is copied, and where it lies on the layout. All of
//! it is pure: the drawing is in `view`.

#![allow(
    clippy::many_single_char_names,
    clippy::too_many_lines,
    clippy::similar_names,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    reason = "layout and geometry code with short coordinates; one function per panel"
)]

use std::fmt::Write as _;

use super::wire::{PathFull, Point};
use crate::tiles::Camera;

/// A path with more stages than this folds its middle into one row.
pub const COLLAPSE_OVER: usize = 12;
/// The stages kept at the start and at the end of a folded path.
pub const KEEP_HEAD: usize = 3;
/// See [`KEEP_HEAD`].
pub const KEEP_TAIL: usize = 3;

/// `1.284` from ps; never `-0.000`.
#[must_use]
pub fn ns(ps: f64) -> String {
    let t = format!("{:.3}", ps / 1000.0);
    if t == "-0.000" { "0.000".to_owned() } else { t }
}

/// A count with a space between the thousands: `1 207`.
#[must_use]
pub fn group(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(' ');
        }
        out.push(ch);
    }
    out
}

/// `rising` or `falling` from the `rise` and `fall` of the server.
#[must_use]
pub fn edge_word(edge: &str) -> &'static str {
    if edge == "fall" { "falling" } else { "rising" }
}

fn edge_letter(edge: &str) -> &'static str {
    match edge {
        "rise" => "r",
        "fall" => "f",
        _ => "",
    }
}

/// The four sections of the table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sec {
    Launch,
    Data,
    Capture,
    Result,
}

impl Sec {
    /// The title.
    #[must_use]
    pub fn title(self) -> &'static str {
        match self {
            Sec::Launch => "Launch clock",
            Sec::Data => "Data path",
            Sec::Capture => "Capture clock",
            Sec::Result => "Result (ns)",
        }
    }

    /// The place in [`Sec::ALL`].
    #[must_use]
    pub fn index(self) -> usize {
        self as usize
    }
}

/// What a row is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowKind {
    /// A section header; a click folds the section.
    Section(Sec),
    /// A clock row: edge, latency, uncertainty, the check.
    Clock,
    /// A cell pin.
    Pin,
    /// A net, in italic.
    Net,
    /// A total (arrival time, required time).
    Sum,
    /// The stages that are folded; a click opens them.
    More,
    /// A row of the result.
    Result,
    /// The slack row of a failing path.
    Violated,
}

/// One row of the table, values in ps.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub kind: RowKind,
    pub point: String,
    pub cell: String,
    pub fo: Option<u32>,
    pub cap: Option<f64>,
    pub trans: Option<f64>,
    pub incr: Option<f64>,
    /// The increment reads `n/a` (a value the timer does not give).
    pub incr_na: bool,
    /// The increment is written with a sign (a correction).
    pub signed: bool,
    pub path: Option<f64>,
    pub edge: &'static str,
    /// The number of the stage of a cell pin, from 1.
    pub stage: Option<usize>,
    /// The index in `points` of a pin or net.
    pub index: Option<usize>,
}

impl Row {
    fn new(kind: RowKind, point: impl Into<String>) -> Self {
        Self {
            kind,
            point: point.into(),
            cell: String::new(),
            fo: None,
            cap: None,
            trans: None,
            incr: None,
            incr_na: false,
            signed: false,
            path: None,
            edge: "",
            stage: None,
            index: None,
        }
    }

    fn clock(point: impl Into<String>, incr: Option<f64>, path: f64) -> Self {
        Self {
            incr,
            path: Some(path),
            ..Self::new(RowKind::Clock, point)
        }
    }

    /// The text of the increment column.
    #[must_use]
    pub fn incr_text(&self) -> String {
        if self.incr_na {
            return "n/a".to_owned();
        }
        match self.incr {
            Some(v) if self.signed && v >= 0.0 => format!("+{}", ns(v)),
            Some(v) => ns(v),
            None => String::new(),
        }
    }
}

/// The stages of the data path: a stage is a pin and the net after it. Returns the range of
/// `points` of each.
#[must_use]
pub fn stages(points: &[Point], first: usize) -> Vec<std::ops::Range<usize>> {
    let mut out: Vec<std::ops::Range<usize>> = Vec::new();
    for (i, p) in points.iter().enumerate().skip(first) {
        match out.last_mut() {
            Some(last) if p.kind != "pin" => last.end = i + 1,
            _ => out.push(i..i + 1),
        }
    }
    out
}

/// The first point of the data path: the launch pin itself (the clock pin of the register, with
/// no delay) belongs to the launch clock section when the server lists it as the first point.
fn data_start(p: &PathFull) -> usize {
    usize::from(p.points.first().is_some_and(|q| {
        q.kind == "pin"
            && q.incr == 0.0
            && (q.pin == p.launch.name || q.cell.as_deref() == Some(p.launch.name.as_str()))
    }))
}

/// The stage that holds point `index`.
#[must_use]
pub fn stage_of(p: &PathFull, index: usize) -> Option<usize> {
    stages(&p.points, data_start(p))
        .iter()
        .position(|r| r.contains(&index))
}

/// How a path is laid out as rows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Layout {
    /// The sections that are folded.
    pub folded: [bool; 4],
    /// The folded middle stages are shown.
    pub open_middle: bool,
    /// The point that is selected: its stage is never folded away.
    pub selected: Option<usize>,
}

fn point_row(p: &Point, index: usize, stage: Option<usize>) -> Row {
    let kind = if p.kind == "pin" {
        RowKind::Pin
    } else {
        RowKind::Net
    };
    Row {
        cell: if kind == RowKind::Net {
            "net".to_owned()
        } else {
            p.master.clone().unwrap_or_default()
        },
        fo: p.fanout,
        cap: p.cap,
        trans: p.slew,
        incr: Some(p.incr),
        path: Some(p.arrival),
        edge: edge_letter(&p.edge),
        stage,
        index: Some(index),
        ..Row::new(kind, p.pin.clone())
    }
}

fn clock_label(name: Option<&str>, edge: &str) -> String {
    format!(
        "clock {} ({} edge)",
        name.unwrap_or("(none)"),
        edge_word(edge)
    )
}

fn latency_label(propagated: bool) -> &'static str {
    if propagated {
        "clock network latency (propagated)"
    } else {
        "clock network latency (ideal)"
    }
}

/// The text of a library check of the capture side.
#[must_use]
pub fn check_label(check: &str) -> &'static str {
    match check {
        "lib_setup" => "library setup time",
        "lib_hold" => "library hold time",
        "output_delay" => "output external delay",
        "time_borrowed" => "time borrowed from endpoint",
        "max_delay" => "max delay",
        _ => "check",
    }
}

#[allow(clippy::too_many_lines, reason = "the four sections in table order")]
/// The rows of the table, with the folded sections left out and the middle of a long data path
/// folded into [`RowKind::More`] rows.
#[must_use]
pub fn rows(p: &PathFull, layout: Layout) -> Vec<Row> {
    let mut out = Vec::new();
    let section = |out: &mut Vec<Row>, s: Sec| out.push(Row::new(RowKind::Section(s), s.title()));
    // Launch clock.
    section(&mut out, Sec::Launch);
    let l = &p.launch;
    let mut t = l.edge_time;
    if !layout.folded[Sec::Launch.index()] {
        out.push(Row::clock(
            clock_label(l.clock.as_deref(), &l.edge),
            Some(l.edge_time),
            t,
        ));
        t += l.latency;
        out.push(Row::clock(latency_label(l.propagated), Some(l.latency), t));
        if let Some(e) = l.ext_delay {
            t += e;
            out.push(Row::clock("input external delay", Some(e), t));
        }
        if data_start(p) == 1 {
            let mut r = point_row(&p.points[0], 0, None);
            r.path = Some(t);
            out.push(r);
        } else if !l.name.is_empty() {
            let mut r = Row::new(RowKind::Pin, l.name.clone());
            r.cell = l.cell.clone().unwrap_or_default();
            r.path = Some(t);
            r.edge = edge_letter(&l.edge);
            out.push(r);
        }
        if let Some(b) = l.borrow {
            t += b;
            out.push(Row::clock("time borrowed", Some(b), t));
        }
        let mut sum = Row::new(RowKind::Sum, "launch clock arrival time");
        sum.path = Some(t);
        out.push(sum);
    }
    // Data path.
    section(&mut out, Sec::Data);
    if !layout.folded[Sec::Data.index()] {
        let st = stages(&p.points, data_start(p));
        let keep_stage = layout
            .selected
            .and_then(|i| st.iter().position(|r| r.contains(&i)));
        let fold = !layout.open_middle && st.len() > COLLAPSE_OVER;
        let hidden =
            |s: usize| fold && s >= KEEP_HEAD && s + KEEP_TAIL < st.len() && keep_stage != Some(s);
        let mut s = 0;
        while s < st.len() {
            if hidden(s) {
                let start = s;
                while s < st.len() && hidden(s) {
                    s += 1;
                }
                let (a, b) = (st[start].start, st[s - 1].end);
                let n = b - a;
                let label = if s - start == 1 {
                    format!("stage {} · {n} points", start + 1)
                } else {
                    format!("stages {} to {} · {n} points", start + 1, s)
                };
                let mut r = Row::new(RowKind::More, label);
                r.incr = Some(p.points[a..b].iter().map(|q| q.incr).sum());
                r.path = Some(p.points[b - 1].arrival);
                out.push(r);
                continue;
            }
            for i in st[s].clone() {
                let stage = (p.points[i].kind == "pin").then_some(s + 1);
                out.push(point_row(&p.points[i], i, stage));
            }
            s += 1;
        }
        let mut sum = Row::new(RowKind::Sum, "data arrival time");
        sum.path = Some(p.arrival);
        out.push(sum);
    }
    // Capture clock.
    section(&mut out, Sec::Capture);
    if !layout.folded[Sec::Capture.index()] {
        if let Some(c) = &p.capture {
            let mut t = c.edge_time;
            out.push(Row::clock(
                clock_label(c.clock.as_deref(), &c.edge),
                Some(c.edge_time),
                t,
            ));
            t += c.latency;
            out.push(Row::clock(latency_label(c.propagated), Some(c.latency), t));
            let mut pin = Row::new(RowKind::Pin, c.name.clone());
            pin.cell = c.cell.clone().unwrap_or_default();
            pin.path = Some(t);
            pin.edge = edge_letter(&c.edge);
            out.push(pin);
            let mut pessimism = Row::clock(
                "clock reconvergence pessimism",
                c.reconvergence_pessimism,
                t,
            );
            pessimism.incr_na = c.reconvergence_pessimism.is_none();
            pessimism.signed = true;
            if let Some(v) = c.reconvergence_pessimism {
                t += v;
                pessimism.path = Some(t);
            }
            out.push(pessimism);
            t += c.uncertainty;
            out.push(Row::clock("clock uncertainty", Some(c.uncertainty), t));
            t += c.check_delta;
            let mut chk = Row::clock(check_label(&c.check), Some(c.check_delta), t);
            chk.cell = c.cell.clone().unwrap_or_default();
            out.push(chk);
            let mut sum = Row::new(RowKind::Sum, "data required time");
            sum.path = Some(p.required);
            out.push(sum);
        } else {
            out.push(Row::new(
                RowKind::Clock,
                "the endpoint has no check of its own (TIM0705)",
            ));
        }
    }
    // Result.
    section(&mut out, Sec::Result);
    if !layout.folded[Sec::Result.index()] {
        for (label, v) in [
            ("data required time", p.required),
            ("data arrival time", -p.arrival),
        ] {
            let mut r = Row::new(RowKind::Result, label);
            r.path = Some(v);
            out.push(r);
        }
        let failing = p.slack < 0.0;
        let mut r = Row::new(
            if failing {
                RowKind::Violated
            } else {
                RowKind::Result
            },
            if failing {
                "slack (VIOLATED)"
            } else {
                "slack (MET)"
            },
        );
        r.path = Some(p.slack);
        out.push(r);
    }
    out
}

/// The path as text: the header and the table, nothing folded, for the clipboard.
#[must_use]
pub fn path_text(p: &PathFull) -> String {
    let mut s = String::new();
    let end = |name: &str, edge: &str, clk: &Option<String>| {
        format!(
            "{name} ({} edge, {})",
            edge_word(edge),
            clk.as_deref().unwrap_or("no clock")
        )
    };
    let _ = writeln!(
        s,
        "Startpoint: {}",
        end(&p.startpoint, &p.launch.edge, &p.launch_clock)
    );
    let _ = writeln!(
        s,
        "Endpoint: {}",
        end(&p.endpoint, &p.edge, &p.capture_clock)
    );
    let _ = writeln!(
        s,
        "Path group: {}",
        p.capture_clock.as_deref().unwrap_or("(unclocked)")
    );
    let _ = writeln!(s, "Check: {}", check_name(&p.check));
    let _ = writeln!(s);
    let table = rows(
        p,
        Layout {
            open_middle: true,
            ..Layout::default()
        },
    );
    let width = table
        .iter()
        .filter(|r| !matches!(r.kind, RowKind::Section(_)))
        .map(|r| r.point.chars().count())
        .max()
        .unwrap_or(5)
        .clamp(5, 72);
    let cell = |v: Option<f64>| v.map_or_else(String::new, ns);
    let _ = writeln!(
        s,
        "{:<width$}  {:<10}  {:>3}  {:>8}  {:>7}  {:>8}  {:>9}",
        "Point", "Cell", "Fo", "Cap fF", "Trans", "Incr", "Path"
    );
    for r in &table {
        if let RowKind::Section(sec) = r.kind {
            let _ = writeln!(s, "{}", sec.title());
            continue;
        }
        let fo = r.fo.map_or_else(String::new, |f| f.to_string());
        let cap = r.cap.map_or_else(String::new, |c| format!("{c:.3}"));
        let line = format!(
            "{:<width$}  {:<10}  {:>3}  {:>8}  {:>7}  {:>8}  {:>9} {}",
            r.point,
            r.cell,
            fo,
            cap,
            cell(r.trans),
            r.incr_text(),
            cell(r.path),
            r.edge
        );
        let _ = writeln!(s, "{}", line.trim_end());
    }
    s
}

/// `Setup (max delay)` or `Hold (min delay)`.
#[must_use]
pub fn check_name(check: &str) -> &'static str {
    if check == "hold" {
        "Hold (min delay)"
    } else {
        "Setup (max delay)"
    }
}

/// What a bar of the launch timeline is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SegKind {
    /// The clock network latency.
    Latency,
    /// The delay of a cell.
    Cell,
    /// The delay of a net.
    Wire,
}

/// A bar on the time axis, in ps from the launch edge.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Seg {
    pub t0: f64,
    pub t1: f64,
    pub kind: SegKind,
    /// The index in `points`.
    pub point: Option<usize>,
    /// The selected point is in this bar.
    pub sel: bool,
}

/// The launch and capture timeline on one time axis.
#[derive(Clone, Debug, PartialEq)]
pub struct Timeline {
    /// The end of the axis in ps.
    pub tmax: f64,
    /// The launch bars in time order: the latency, then one per cell and net.
    pub launch: Vec<Seg>,
    /// The clock period: from the launch edge to the capture edge.
    pub period: Option<(f64, f64)>,
    /// The capture latency after the capture edge.
    pub capture_latency: Option<(f64, f64)>,
    /// The bar between the required and the arrival time.
    pub result: (f64, f64),
    pub required: f64,
    pub arrival: f64,
    pub slack: f64,
    /// The tick positions in ps.
    pub ticks: Vec<f64>,
}

/// The smallest of 1, 2 and 5 times a power of ten that gives at most `max_ticks` steps over
/// `range`; 1 when the range is not a positive number.
#[must_use]
pub fn nice_step(range: f64, max_ticks: usize) -> f64 {
    if !range.is_finite() || range <= 0.0 || max_ticks == 0 {
        return 1.0;
    }
    #[allow(clippy::cast_precision_loss, reason = "a tick count is small")]
    let raw = range / max_ticks as f64;
    let pow = 10_f64.powf(raw.log10().floor());
    for m in [1.0, 2.0, 5.0, 10.0] {
        if m * pow >= raw {
            return m * pow;
        }
    }
    10.0 * pow
}

/// The multiples of `step` from 0 up to `max`.
#[must_use]
pub fn tick_positions(max: f64, step: f64) -> Vec<f64> {
    if !max.is_finite() || !step.is_finite() || step <= 0.0 || max < 0.0 {
        return vec![0.0];
    }
    let mut v = Vec::new();
    let mut i = 0.0_f64;
    while i * step <= max + step * 1e-9 && v.len() < 64 {
        v.push(i * step);
        i += 1.0;
    }
    v
}

/// The timeline of a path, or none when it has no point. Times are ps from the launch edge.
#[must_use]
pub fn timeline(p: &PathFull, selected: Option<usize>) -> Option<Timeline> {
    if p.points.is_empty() {
        return None;
    }
    let origin = p.launch.edge_time;
    let mut launch = vec![Seg {
        t0: 0.0,
        t1: p.launch.latency,
        kind: SegKind::Latency,
        point: None,
        sel: false,
    }];
    for (i, q) in p.points.iter().enumerate() {
        let end = q.arrival - origin;
        let start = end - q.incr;
        if q.incr == 0.0 && selected != Some(i) {
            continue;
        }
        launch.push(Seg {
            t0: start.min(end),
            t1: start.max(end),
            kind: if q.kind == "pin" {
                SegKind::Cell
            } else {
                SegKind::Wire
            },
            point: Some(i),
            sel: selected == Some(i),
        });
    }
    let (period, capture_latency) = match &p.capture {
        Some(c) => {
            let edge = c.edge_time - origin;
            (Some((0.0, edge)), Some((edge, edge + c.latency)))
        }
        None => (None, None),
    };
    let required = p.required - origin;
    let arrival = p.arrival - origin;
    let mut tmax = arrival.max(required).max(0.0);
    for s in &launch {
        tmax = tmax.max(s.t1);
    }
    for (_, e) in period.into_iter().chain(capture_latency) {
        tmax = tmax.max(e);
    }
    if tmax <= 0.0 {
        tmax = 1.0;
    }
    let step = nice_step(tmax / 1000.0, 8) * 1000.0;
    Some(Timeline {
        tmax,
        launch,
        period,
        capture_latency,
        result: (required.min(arrival), required.max(arrival)),
        required,
        arrival,
        slack: p.slack,
        ticks: tick_positions(tmax, step),
    })
}

/// The x of time `t` on an axis of `tmax` drawn from `left` to `right`.
#[must_use]
pub fn axis_x(t: f64, tmax: f64, left: f32, right: f32) -> f32 {
    if tmax <= 0.0 || !t.is_finite() {
        return left;
    }
    #[allow(clippy::cast_possible_truncation, reason = "a screen position")]
    let f = (t / tmax).clamp(0.0, 1.0) as f32;
    left + f * (right - left)
}

/// The bar of a profile cell: from `path - incr` to `path` as fractions of the axis, ordered and
/// kept in 0 to 1; none when there is no increment or the axis is empty.
#[must_use]
pub fn profile_span(path: f64, incr: f64, tmax: f64) -> Option<(f32, f32)> {
    if tmax.is_nan() || tmax <= 0.0 || !path.is_finite() || !incr.is_finite() {
        return None;
    }
    let (a, b) = ((path - incr).min(path), (path - incr).max(path));
    #[allow(clippy::cast_possible_truncation, reason = "a fraction of a width")]
    let f = |t: f64| (t / tmax).clamp(0.0, 1.0) as f32;
    Some((f(a), f(b)))
}

/// The pins of the path that have a place, in path order: the index in `points` and DBU.
#[must_use]
pub fn trace(points: &[Point]) -> Vec<(usize, [i32; 2])> {
    points
        .iter()
        .enumerate()
        .filter(|(_, p)| p.kind == "pin")
        .filter_map(|(i, p)| Some((i, [p.x?, p.y?])))
        .collect()
}

/// The box `[x0, y0, x1, y1]` of the placed pins of the path.
#[must_use]
pub fn bbox(points: &[Point]) -> Option<[i32; 4]> {
    trace(points).iter().fold(None, |acc, (_, p)| match acc {
        None => Some([p[0], p[1], p[0], p[1]]),
        Some(b) => Some([
            b[0].min(p[0]),
            b[1].min(p[1]),
            b[2].max(p[0]),
            b[3].max(p[1]),
        ]),
    })
}

/// The smallest extent a view is fitted to, so a path of one place does not zoom to a point.
const MIN_EXTENT: f64 = 2000.0;

/// The camera that fits `b` in a view of `w` by `h` points, with a margin.
#[must_use]
pub fn fit_box(b: [i32; 4], w: f32, h: f32) -> Camera {
    let ex = (f64::from(b[2] - b[0])).max(MIN_EXTENT);
    let ey = (f64::from(b[3] - b[1])).max(MIN_EXTENT);
    let scale = (f64::from(w.max(1.0)) * 0.8 / ex).min(f64::from(h.max(1.0)) * 0.8 / ey);
    Camera {
        center: [
            f64::midpoint(f64::from(b[0]), f64::from(b[2])),
            f64::midpoint(f64::from(b[1]), f64::from(b[3])),
        ],
        scale,
    }
}

/// The point of the path whose place is nearest to `at` (screen points through `to_screen`)
/// within `radius`.
#[must_use]
pub fn nearest_point(
    points: &[(usize, [i32; 2])],
    at: [f32; 2],
    radius: f32,
    to_screen: impl Fn([i32; 2]) -> [f32; 2],
) -> Option<usize> {
    let mut best: Option<(f32, usize)> = None;
    for (i, p) in points {
        let s = to_screen(*p);
        let d = (s[0] - at[0]).hypot(s[1] - at[1]);
        if d <= radius && best.is_none_or(|(bd, _)| d < bd) {
            best = Some((d, *i));
        }
    }
    best.map(|(_, i)| i)
}
