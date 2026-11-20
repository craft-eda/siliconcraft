//! `OpenSTA` on the traces of the replay (`bench timing-correlate --design ibex.minimal
//! --rtl-trace`).
//!
//! The reference tool reads a VCD with `read_vcd -scope`, annotates the pins it finds by name and
//! propagates the rest. Two reads on the routed netlist, for each program, over one window (the
//! one of the replay: from one period before the first edge to the tick before the last edge, the
//! window of the exact check):
//!
//! - **(i) gate-level trace.** The routed netlist simulated with the cell models, as the exact
//!   check does. Every net is in the trace, so every net can be annotated: what is left to differ
//!   is the power model (the library tables, the slews, the groups), and the reference tool's
//!   rule for a pin the trace does not name. Its power against `power.report` of the replay, and
//!   its activity net by net against the replay. The VCD files are checked against the FST files
//!   before (`rtl_error::vcd_check`), so the two are one trace.
//! - **(ii) RTL trace.** The same read of the RTL trace: only the signals whose name is a name of
//!   the netlist are annotated. Its power against (a) of `rtl_error`, and its activity per net
//!   against the replay.
//!
//! The activity of every output pin (`ALL` lines) and of every input port (`PORT` lines) is
//! printed by a Tcl loop ([`DUMP_ALL`], [`DUMP_PORTS`]) with the origin the tool gives it; a pin
//! the loop cannot read is an `ALLERR` line. Every line of the output of the tool is classified
//! ([`classify_log`]): a line of no known shape, an `ALLERR` line, a warning that is no black box
//! of a filler or tap cell, a line that does not read, a net that two lines name, a count that
//! disagrees with the list it counts, and a dumped net that matches no replay net by name or by
//! driver pin fail the run.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Context, Result, bail};

use super::Tools;
use super::correlate::plain;
use super::power::{DUMP_ALL, DUMP_PORTS, GROUPS, rel, sta_run_raw};
use super::rtl_error::{
    Analysis, BUCKETS, By, Cmp, MEASURED_GROUPS, PARTS, Power, Program, Role, bucket, put,
    render_power, render_table, render_worst, table,
};
use super::rtl_trace::SCOPE;

/// `OpenSTA` prints the activity of a pin as a density per second; ours is per ns.
const TO_NS: f64 = 1e-9;

/// The tolerance of an annotated activity against the replay: the density has 6 significant
/// digits in the output of the tool, so 1e-5 relative; the duty has 3 decimals, so its error is
/// at most 0.0005 and 0.0006 is the bound.
const TOL_DENSITY: f64 = 1e-5;
const TOL_PROB: f64 = 6e-4;

/// What the dump gave.
#[derive(Debug, Default)]
pub(super) struct Dump {
    /// By net name: density in toggles per ns, probability and the origin the tool prints.
    pub nets: BTreeMap<String, (f64, f64, String)>,
    /// The net of each driver pin (`ALL` lines).
    pub pins: BTreeMap<String, String>,
    /// The `ALL` and `PORT` lines that do not read.
    pub unparsed: Vec<String>,
    /// The nets that two lines name.
    pub duplicates: Vec<String>,
    /// The `ALLERR` lines: a pin or a port the Tcl loop could not read.
    pub errors: Vec<String>,
    /// The `NONET` lines: output pins on no net.
    pub nonet: Vec<String>,
    /// The `PORT` lines read.
    pub ports: u64,
}

/// Reads the `ALL <net> <cell> <pin> <density> <duty> <origin> [<min rise slew> <min fall slew>]`
/// lines, the `PORT <name> <density> <duty> <origin>` lines, the `NONET <pin>` lines and the
/// `ALLERR <name> <message>` lines. Every line of one of the four tags must read.
pub(super) fn parse_dump(text: &str) -> Dump {
    let mut out = Dump::default();
    for l in text.lines() {
        let w: Vec<&str> = l.split_whitespace().collect();
        let (net, pin, d, p, origin) = match w.as_slice() {
            ["ALLERR", ..] => {
                out.errors.push(l.to_owned());
                continue;
            }
            ["NONET", pin] => {
                out.nonet.push(plain(pin));
                continue;
            }
            ["NONET", ..] => {
                out.unparsed.push(l.to_owned());
                continue;
            }
            ["ALL", net, _cell, pin, d, p, origin, rest @ ..]
                if rest.is_empty() || rest.len() == 2 =>
            {
                (*net, Some(*pin), *d, *p, *origin)
            }
            ["PORT", name, d, p, origin] => (*name, None, *d, *p, *origin),
            [tag, ..] if *tag == "ALL" || *tag == "PORT" => {
                out.unparsed.push(l.to_owned());
                continue;
            }
            _ => continue,
        };
        let (Ok(d), Ok(p)) = (d.parse::<f64>(), p.parse::<f64>()) else {
            out.unparsed.push(l.to_owned());
            continue;
        };
        if !d.is_finite() || !p.is_finite() {
            out.unparsed.push(l.to_owned());
            continue;
        }
        let net = plain(net);
        if let Some(pin) = pin {
            out.pins.insert(plain(pin), net.clone());
        } else {
            out.ports += 1;
        }
        if out
            .nets
            .insert(net.clone(), (d * TO_NS, p, origin.to_owned()))
            .is_some()
        {
            out.duplicates.push(net);
        }
    }
    out
}

/// What `read_vcd` and the dump gave.
struct Read {
    dump: Dump,
    power: Power,
    lines: LogLines,
    /// What `report_activity_annotation` listed.
    annotation: Annotation,
    /// The drivers `report_parasitic_annotation` lists as unannotated, and the count it gives.
    spef_unannotated: Vec<String>,
}

/// The lines of the output of the tool by class.
#[derive(Debug, Default)]
pub(super) struct LogLines {
    /// Lines by class name.
    pub counts: BTreeMap<String, u64>,
    /// The warnings and errors by code with the first line of each.
    pub diagnostics: BTreeMap<String, (u64, String)>,
    /// The black boxes of `Warning 198` by the library cell name that was not found.
    pub black_boxes: BTreeMap<String, u64>,
    /// The lines of no known shape.
    pub unknown: Vec<String>,
    /// The drivers listed after `Found N unannotated drivers.` and the N.
    pub spef_unannotated: Vec<String>,
    pub spef_count: Option<u64>,
    /// The N of `Annotated N pin activities.`.
    pub annotated_pins: Option<u64>,
}

/// The library cells that a black box may stand for: the filler, tap and decap cells have no
/// power in the library (`OpenSTA` makes black boxes of them).
const BLACK_BOX_OK: [&str; 3] = ["__fill_", "__tap", "__decap"];

fn is_power_row(first: &str) -> bool {
    [
        "Sequential",
        "Combinational",
        "Clock",
        "Macro",
        "Pad",
        "Total",
    ]
    .contains(&first)
}

/// Sorts every line of the output of a run of the reference tool into a class, so that no line is
/// ignored. The shapes: the warnings, the unannotated drivers of the parasitics, the activity
/// summary, the block between `ANNOT_BEGIN` and `ANNOT_END` (read by [`parse_annotation`]), the
/// `UNITS` line, the `EP` lines, the lines of the power table, and the `ALL`, `PORT` and
/// `ALLERR` lines. A line that is none of them is in `unknown`.
#[allow(
    clippy::too_many_lines,
    reason = "one table of the shapes of the lines of the tool"
)]
pub(super) fn classify_log(text: &str) -> LogLines {
    #[derive(PartialEq)]
    enum State {
        Normal,
        Spef(u64),
        Block,
    }
    let mut out = LogLines::default();
    let mut state = State::Normal;
    let bump = |out: &mut LogLines, c: &str| *out.counts.entry(c.to_owned()).or_default() += 1;
    for l in text.lines() {
        let t = l.trim();
        let w: Vec<&str> = t.split_whitespace().collect();
        match state {
            State::Block => {
                if t == "ANNOT_END" {
                    state = State::Normal;
                    bump(&mut out, "marker");
                } else {
                    bump(&mut out, "annotation report line");
                }
                continue;
            }
            State::Spef(rem) => {
                if rem > 0 && l.starts_with(' ') && w.len() == 1 {
                    out.spef_unannotated.push(plain(w[0]));
                    bump(&mut out, "unannotated driver of the parasitics");
                    state = State::Spef(rem - 1);
                    continue;
                }
                state = State::Normal;
            }
            State::Normal => {}
        }
        if t.is_empty() {
            bump(&mut out, "blank");
        } else if t.starts_with("Warning")
            || t.starts_with("Error")
            || t.starts_with("[WARNING")
            || t.starts_with("[ERROR")
        {
            let code: String = t.split(':').next().unwrap_or(t).trim().to_owned();
            let e = out
                .diagnostics
                .entry(code.clone())
                .or_insert((0, t.to_owned()));
            e.0 += 1;
            bump(&mut out, &code);
            if code == "Warning 198"
                && let Some(m) = t
                    .split_once("module ")
                    .and_then(|(_, r)| r.split_whitespace().next())
            {
                *out.black_boxes.entry(m.to_owned()).or_default() += 1;
            }
        } else if let ["Found", n, "unannotated", "drivers."] = w.as_slice() {
            let n: u64 = n.parse().unwrap_or(0);
            out.spef_count = Some(n);
            state = State::Spef(n);
            bump(&mut out, "count of the unannotated drivers");
        } else if let ["Found", _, "partially", "unannotated", "drivers."] = w.as_slice() {
            bump(&mut out, "count of the partly unannotated drivers");
        } else if let ["Annotated", n, "pin", "activities."] = w.as_slice() {
            out.annotated_pins = n.parse().ok();
            bump(&mut out, "count of the annotated activities");
        } else if t == "ANNOT_BEGIN" {
            state = State::Block;
            bump(&mut out, "marker");
        } else if w.first() == Some(&"UNITS") {
            bump(&mut out, "UNITS line");
        } else if w.first() == Some(&"EP") && w.len() == 3 {
            bump(&mut out, "EP endpoint slack");
        } else if w.first() == Some(&"ALL") {
            bump(&mut out, "ALL pin activity");
        } else if w.first() == Some(&"PORT") {
            bump(&mut out, "PORT port activity");
        } else if w.first() == Some(&"NONET") {
            bump(&mut out, "NONET output pin on no net");
        } else if w.first() == Some(&"ALLERR") {
            bump(&mut out, "ALLERR unreadable pin");
        } else if (w.first() == Some(&"Group") && w.contains(&"Internal"))
            || (w.last() == Some(&"(Watts)") && w.first() == Some(&"Power"))
        {
            bump(&mut out, "power table header");
        } else if t.chars().all(|c| c == '-') {
            bump(&mut out, "power table rule");
        } else if w.first().is_some_and(|f| is_power_row(f))
            && w.len() >= 5
            && w[1].parse::<f64>().is_ok()
        {
            bump(&mut out, "power table row");
        } else if !w.is_empty() && w.iter().all(|x| x.ends_with('%')) {
            bump(&mut out, "power table share");
        } else {
            out.unknown.push(l.to_owned());
        }
    }
    out
}

/// The pins `report_activity_annotation` lists.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Annotation {
    /// The summary lines (`vcd 815`, `unannotated 57414`) in order.
    pub summary: Vec<(String, u64)>,
    /// The origin and the name of each annotated pin.
    pub annotated: Vec<(String, String)>,
    /// The name of each unannotated pin.
    pub unannotated: Vec<String>,
    /// The lines that are none of these.
    pub other: Vec<String>,
}

/// Reads the lines of `report_activity_annotation -report_annotated -report_unannotated`: the
/// summary (`<origin> <count>`), `Annotated pins:` with `  <origin> <pin>` lines and
/// `Unannotated pins:` with ` <pin>` lines. A line that is none of these is kept.
pub(super) fn parse_annotation(lines: &[&str]) -> Annotation {
    let mut a = Annotation::default();
    let mut part = 0;
    for l in lines {
        let t = l.trim();
        if t.is_empty() {
            continue;
        }
        match t {
            "Annotated pins:" => part = 1,
            "Unannotated pins:" => part = 2,
            _ => match (part, t.split_whitespace().collect::<Vec<_>>().as_slice()) {
                (0, [k, n]) if n.parse::<u64>().is_ok() => {
                    a.summary.push(((*k).to_owned(), n.parse().unwrap_or(0)));
                }
                (1, [k, pin]) => a.annotated.push(((*k).to_owned(), plain(pin))),
                (2, [pin]) => a.unannotated.push(plain(pin)),
                _ => a.other.push((*l).to_owned()),
            },
        }
    }
    a
}

/// The count of annotated pins that the summary of the annotation report gives: its entries but
/// `unannotated`.
fn summary_annotated(a: &Annotation) -> u64 {
    a.summary
        .iter()
        .filter(|(k, _)| k != "unannotated")
        .map(|(_, c)| c)
        .sum()
}

/// What the module returns to the run.
pub(super) struct StaOut {
    pub report: String,
    pub measured: BTreeMap<String, f64>,
    pub failures: Vec<String>,
}

/// Runs `OpenSTA` with the VCD `vcd` read over `begin..end` ticks (ps).
fn read(
    t: &Tools,
    wd: &Path,
    plain_dir: &Path,
    tag: &str,
    vcd: &Path,
    window: (u64, u64),
) -> Result<Read> {
    let pre = format!(
        "read_vcd -scope {SCOPE} -begin_time {} -end_time {} {}\nputs \"ANNOT_BEGIN\"\n\
         report_activity_annotation -report_annotated -report_unannotated\nputs \"ANNOT_END\"\n",
        window.0,
        window.1,
        vcd.display()
    );
    let (o, text) = sta_run_raw(
        t,
        wd,
        plain_dir,
        tag,
        &wd.join("out/ours.spef"),
        &pre,
        &format!("{DUMP_ALL}{DUMP_PORTS}"),
    )?;
    let dump = parse_dump(&text);
    let mut power = Power::new();
    for (key, row) in GROUPS {
        power.insert(
            key.to_owned(),
            o.power
                .get(row)
                .copied()
                .with_context(|| format!("OpenSTA ({tag}) printed no power row {row}"))?,
        );
    }
    power.insert(
        "total".to_owned(),
        o.power
            .get("Total")
            .copied()
            .with_context(|| format!("OpenSTA ({tag}) printed no total power"))?,
    );
    let mut lines = Vec::new();
    let mut inside = false;
    for l in text.lines() {
        if l.trim() == "ANNOT_END" {
            inside = false;
        }
        if inside {
            lines.push(l);
        }
        if l.trim() == "ANNOT_BEGIN" {
            inside = true;
        }
    }
    let annotation = parse_annotation(&lines);
    let log = classify_log(&text);
    Ok(Read {
        dump,
        power,
        spef_unannotated: o.unannotated,
        lines: log,
        annotation,
    })
}

/// The window of both reads, in ticks of the trace (ps): from one period before the first edge to
/// the tick before the last edge. This is the window of the exact check, in which the toggles and
/// the time at 1 of the gate-level trace are those of the replay, and its length is the duration
/// of the replay less one tick.
///
/// # Errors
/// A first edge less than one period after time 0, a trace of no cycle, or a tick that is not a
/// picosecond.
pub(super) fn window(a: &Analysis) -> Result<(u64, u64)> {
    // `read_vcd` takes its window in the time unit of the file: Verilator writes picoseconds.
    if a.tick_fs != 1000 {
        bail!(
            "the tick of the trace of {} is {} fs, not 1 ps",
            a.name,
            a.tick_fs
        );
    }
    let cycles = a
        .cycles
        .checked_sub(1)
        .filter(|&c| c > 0)
        .with_context(|| format!("the trace of {} has {} cycles", a.name, a.cycles))?;
    let period = a
        .last_edge
        .checked_sub(a.first_edge)
        .map(|d| d / cycles)
        .filter(|&p| p > 0)
        .with_context(|| format!("the edges of the trace of {} are not in order", a.name))?;
    let begin = a.first_edge.checked_sub(period).with_context(|| {
        format!(
            "the first edge {} of {} is before one period {period}",
            a.first_edge, a.name
        )
    })?;
    let end = a
        .last_edge
        .checked_sub(1)
        .with_context(|| format!("the last edge of {} is at tick 0", a.name))?;
    Ok((begin, end))
}

/// Runs both reads for every program.
///
/// # Errors
/// A tool that fails, or a trace whose window cannot be read.
#[allow(
    clippy::too_many_lines,
    reason = "one report: two reads per program, each with its tables"
)]
pub(super) fn run(
    t: &Tools,
    wd: &Path,
    plain_dir: &Path,
    an: &[Analysis],
    progs: &[Program],
    power: &[(Power, Power, Power, Power)],
) -> Result<StaOut> {
    let mut out = StaOut {
        report: String::new(),
        measured: BTreeMap::new(),
        failures: Vec::new(),
    };
    for (i, (a, p)) in an.iter().zip(progs).enumerate() {
        let name = &a.name;
        let window = window(a)?;
        let (pr, pa, pb, pm) = &power[i];
        let reads = [
            (
                "gate",
                "(i) gate-level trace, every net in the trace",
                &p.gate_vcd,
                vec![("model", pm), ("replay with counts", pr)],
            ),
            (
                "rtl",
                "(ii) RTL trace, the signals that carry a name of the netlist",
                &p.rtl_vcd,
                vec![("replay", pr), ("(a)", pa), ("(b)", pb)],
            ),
        ];
        for (tag, what, vcd, refs) in reads {
            let r = read(
                t,
                wd,
                plain_dir,
                &format!("sta-vcd-{tag}-{name}"),
                vcd,
                window,
            )?;
            let _ = writeln!(
                out.report,
                "OpenSTA read_vcd of {name}, {what}: window {} to {} ps (one period before the \
                 first edge to the tick before the last), {} nets dumped",
                window.0,
                window.1,
                r.dump.nets.len()
            );
            let text = render_read(a, &r, &refs, tag, &mut out);
            out.report.push_str(&text);
        }
    }
    Ok(out)
}

/// A count as `usize`, saturating.
fn to_usize(n: u64) -> usize {
    usize::try_from(n).unwrap_or(usize::MAX)
}

/// The failures of a read: every line that did not read or that no class has.
#[allow(
    clippy::too_many_lines,
    reason = "one list of the checks of a read, each a few lines"
)]
fn failures(a: &Analysis, tag: &str, r: &Read, pair: &Pairing) -> Vec<String> {
    let name = &a.name;
    let mut f = Vec::new();
    let add = |f: &mut Vec<String>, what: &str, n: usize, first: &str| {
        if n > 0 {
            f.push(format!("OpenSTA {tag} {name}: {n} {what}, first: {first}"));
        }
    };
    add(
        &mut f,
        "ALL or PORT lines do not read",
        r.dump.unparsed.len(),
        r.dump.unparsed.first().map_or("", String::as_str),
    );
    add(
        &mut f,
        "ALLERR lines (a pin or port the dump cannot read)",
        r.dump.errors.len(),
        r.dump.errors.first().map_or("", String::as_str),
    );
    add(
        &mut f,
        "nets are named by two lines",
        r.dump.duplicates.len(),
        &r.dump
            .duplicates
            .iter()
            .take(3)
            .cloned()
            .collect::<Vec<_>>()
            .join(", "),
    );
    add(
        &mut f,
        "lines of report_activity_annotation do not read",
        r.annotation.other.len(),
        r.annotation.other.first().map_or("", String::as_str),
    );
    add(
        &mut f,
        "lines of the output have no known shape",
        r.lines.unknown.len(),
        r.lines.unknown.first().map_or("", String::as_str),
    );
    for (code, (n, line)) in &r.lines.diagnostics {
        if code != "Warning 198" {
            add(&mut f, &format!("lines of `{code}`"), to_usize(*n), line);
        }
    }
    for (m, n) in &r.lines.black_boxes {
        if !BLACK_BOX_OK.iter().any(|k| m.contains(k)) {
            add(
                &mut f,
                "black boxes of a library cell that is no filler, tap or decap cell",
                to_usize(*n),
                m,
            );
        }
    }
    // The counts of the tool against the lists they count.
    let listed = r.annotation.annotated.len() as u64;
    let counted = r.lines.annotated_pins.unwrap_or(u64::MAX);
    if counted != listed || summary_annotated(&r.annotation) != listed {
        f.push(format!(
            "OpenSTA {tag} {name}: `Annotated N pin activities` says {counted}, the report lists \
             {listed} and its summary {}",
            summary_annotated(&r.annotation)
        ));
    }
    if r.lines.spef_count != Some(r.lines.spef_unannotated.len() as u64) {
        f.push(format!(
            "OpenSTA {tag} {name}: `Found N unannotated drivers` says {:?}, {} are listed",
            r.lines.spef_count,
            r.lines.spef_unannotated.len()
        ));
    }
    let unannotated = r
        .annotation
        .summary
        .iter()
        .find(|(k, _)| k == "unannotated")
        .map(|x| x.1);
    if unannotated != Some(r.annotation.unannotated.len() as u64) {
        f.push(format!(
            "OpenSTA {tag} {name}: the summary says {unannotated:?} unannotated pins, {} are listed",
            r.annotation.unannotated.len()
        ));
    }
    if r.dump.nonet.len() as u64 != a.unconnected_outputs {
        f.push(format!(
            "OpenSTA {tag} {name}: {} output pins on no net in the dump, {} in the netlist",
            r.dump.nonet.len(),
            a.unconnected_outputs
        ));
    }
    add(
        &mut f,
        "dumped nets match no replay net by name or by driver pin and are no net of the replay's other classes",
        pair.unpaired.len(),
        &pair
            .unpaired
            .iter()
            .take(3)
            .cloned()
            .collect::<Vec<_>>()
            .join(", "),
    );
    f
}

/// How many of `names` are in each class and the first of each.
fn count_by<'a>(
    names: impl Iterator<Item = &'a str>,
    class: &dyn Fn(&str) -> String,
) -> BTreeMap<String, (u64, Vec<String>)> {
    let mut m: BTreeMap<String, (u64, Vec<String>)> = BTreeMap::new();
    for n in names {
        let e = m.entry(class(n)).or_default();
        e.0 += 1;
        if e.1.len() < 3 {
            e.1.push(n.to_owned());
        }
    }
    m
}

/// The class of a pin name: a port bit (input or output) or a pin of a flop or of another cell.
fn pin_class(a: &Analysis, pin: &str) -> String {
    match pin.rsplit_once('/') {
        None => match a.ports.iter().find(|(n, _)| n == pin) {
            Some((_, true)) => "input port bit",
            Some((_, false)) => "output port bit",
            None => "name that is no port",
        },
        Some((inst, _)) if a.flops.contains(inst) => "pin of a flop",
        Some(_) => "pin of another cell",
    }
    .to_owned()
}

fn render_counts(s: &mut String, what: &str, m: &BTreeMap<String, (u64, Vec<String>)>) {
    for (k, (n, first)) in m {
        let _ = writeln!(s, "    {what} {k}: {n}; first: {}", first.join(", "));
    }
}

/// The match of the replay's nets with the lines of the dump.
pub(super) struct Pairing {
    /// The value of each net of the replay: by its name, else by its driver pin.
    pub cmp: Cmp,
    /// The replay net and the dumped name of each net matched by the driver pin.
    pub by_pin: Vec<(String, String)>,
    /// The dumped nets that no replay net uses (by name or by pin) and that are no net of another
    /// class of the replay.
    pub unpaired: Vec<String>,
}

/// Matches the nets of `a` with the lines of `dump`: by net name; a net with no line of that name
/// takes the line of its driver pin (the tool names a net that an `assign` ties to an output port
/// `netN`, and the netlist reader names it by the port, but the driver pin has one name).
pub(super) fn pair(a: &Analysis, dump: &Dump) -> Pairing {
    let mut est = Vec::with_capacity(a.nets.len());
    let mut by_pin = Vec::new();
    let mut used: std::collections::HashSet<&str> = std::collections::HashSet::new();
    for n in &a.nets {
        if let Some(v) = dump.nets.get(&n.name) {
            used.insert(n.name.as_str());
            est.push(Some((v.0, v.1)));
            continue;
        }
        let by = n
            .driver
            .as_ref()
            .and_then(|pin| dump.pins.get(pin))
            .and_then(|net| dump.nets.get(net).map(|v| (net, v)));
        if let Some((net, v)) = by {
            used.insert(net.as_str());
            by_pin.push((n.name.clone(), net.clone()));
            est.push(Some((v.0, v.1)));
        } else {
            est.push(None);
        }
    }
    let missing = a
        .nets
        .iter()
        .zip(&est)
        .filter(|(_, e)| e.is_none())
        .map(|(n, _)| n.name.clone())
        .collect();
    let unpaired = dump
        .nets
        .keys()
        .filter(|k| !used.contains(k.as_str()) && !a.other_nets.contains_key(k.as_str()))
        .cloned()
        .collect();
    Pairing {
        cmp: Cmp { est, missing },
        by_pin,
        unpaired,
    }
}

/// The nets selected by `select` against the replay, in two lists. `bad`: no line, an origin
/// other than `vcd` (the net was not annotated from the trace), a probability off by more than
/// the digits of the output of the tool, or a density that differs by more than those digits and
/// is not one toggle. `one_toggle`: the density is one toggle off, which the tool does at the edge
/// of the window for one signal (see the page); its count is a limit.
pub(super) fn annotated_mismatch(
    a: &Analysis,
    cmp: &Cmp,
    dump: &Dump,
    pairing: &Pairing,
    select: &dyn Fn(&super::rtl_error::NetRec) -> bool,
) -> (Vec<String>, Vec<String>) {
    let by_pin: HashMap<&str, &str> = pairing
        .by_pin
        .iter()
        .map(|(r, d)| (r.as_str(), d.as_str()))
        .collect();
    let (mut bad, mut one) = (Vec::new(), Vec::new());
    for (n, e) in a.nets.iter().zip(&cmp.est) {
        if !select(n) {
            continue;
        }
        let Some((d, p)) = *e else {
            bad.push(format!("{}: no line in the dump", n.name));
            continue;
        };
        let dumped = by_pin.get(n.name.as_str()).copied().unwrap_or(&n.name);
        let origin = dump.nets.get(dumped).map_or("", |v| v.2.as_str());
        let diff = (d - n.d).abs();
        let digits = diff <= TOL_DENSITY * n.d.max(1e-12);
        // The toggles that the difference of the density is, over the duration of the replay.
        let toggles = diff * a.ns;
        let edge = !digits && (0.9..=1.1).contains(&toggles);
        let line = format!(
            "{}: origin {origin}, density {d} and probability {p}, replayed {} and {}",
            n.name, n.d, n.p
        );
        if origin != "vcd" || (p - n.p).abs() > TOL_PROB || !(digits || edge) {
            bad.push(line);
        } else if edge {
            one.push(line);
        }
    }
    (bad, one)
}

/// The report of one read: the match, the origins, the activity and the power.
#[allow(
    clippy::too_many_lines,
    clippy::cast_precision_loss,
    reason = "one report"
)]
fn render_read(
    a: &Analysis,
    r: &Read,
    refs: &[(&str, &Power)],
    tag: &str,
    out: &mut StaOut,
) -> String {
    let mut s = String::new();
    let name = &a.name;
    let measured = &mut out.measured;
    let n = &r.annotation;
    let _ = writeln!(
        s,
        "  report_activity_annotation: {}; {} lines that are none of its lists",
        n.summary
            .iter()
            .map(|(k, c)| format!("{k} {c}"))
            .collect::<Vec<_>>()
            .join(", "),
        n.other.len()
    );
    let ann = count_by(n.annotated.iter().map(|x| x.1.as_str()), &|p| {
        pin_class(a, p)
    });
    let unann = count_by(n.unannotated.iter().map(String::as_str), &|p| {
        pin_class(a, p)
    });
    render_counts(&mut s, "annotated pins of class", &ann);
    render_counts(&mut s, "unannotated pins of class", &unann);
    // Every line of the output, by class.
    let _ = writeln!(
        s,
        "  every line of the output of the tool, by class: {}",
        r.lines
            .counts
            .iter()
            .map(|(k, c)| format!("{k} {c}"))
            .collect::<Vec<_>>()
            .join(", ")
    );
    for (code, (c, first)) in &r.lines.diagnostics {
        let boxes: Vec<String> = r
            .lines
            .black_boxes
            .iter()
            .map(|(m, c)| format!("{m} x{c}"))
            .collect();
        let _ = writeln!(
            s,
            "    `{code}`: {c} lines; first: {first}{}",
            if code == "Warning 198" {
                format!("; black boxes of: {}", boxes.join(", "))
            } else {
                String::new()
            }
        );
    }
    let spef = count_by(r.spef_unannotated.iter().map(String::as_str), &|p| {
        pin_class(a, p)
    });
    let _ = writeln!(
        s,
        "  drivers that report_parasitic_annotation lists as unannotated: {} (the count the tool \
         gives: {:?})",
        r.spef_unannotated.len(),
        r.lines.spef_count
    );
    render_counts(&mut s, "  unannotated driver of class", &spef);
    let _ = writeln!(
        s,
        "  output pins on no net (the dump has a `NONET` line for each): {} in the dump, {} in the \
         netlist",
        r.dump.nonet.len(),
        a.unconnected_outputs
    );
    let _ = writeln!(
        s,
        "  lines that do not read: {} ALL or PORT lines, {} ALLERR lines, {} lines of no known \
         shape, {} nets named twice",
        r.dump.unparsed.len(),
        r.dump.errors.len(),
        r.lines.unknown.len(),
        r.dump.duplicates.len()
    );
    let mut origins: BTreeMap<&str, u64> = BTreeMap::new();
    for (_, _, o) in r.dump.nets.values() {
        *origins.entry(o.as_str()).or_default() += 1;
    }
    let _ = writeln!(
        s,
        "  origin of the activity of the {} dumped nets ({} output pins by ALL lines, {} input \
         ports by PORT lines): {origins:?}",
        r.dump.nets.len(),
        r.dump.pins.len(),
        r.dump.ports
    );
    let pairing = pair(a, &r.dump);
    let cmp = &pairing.cmp;
    let _ = writeln!(
        s,
        "  nets of the replay with an activity line: {} of {}, {} of them matched by the driver \
         pin because the tool names the net differently",
        cmp.est.iter().flatten().count(),
        a.nets.len(),
        pairing.by_pin.len()
    );
    for (rn, dn) in pairing.by_pin.iter().take(3) {
        let _ = writeln!(s, "    for example the net {rn} is {dn} in the dump");
    }
    // Nets of the replay the dump lacks, by their row of the tables.
    let index: HashMap<&str, usize> = a
        .nets
        .iter()
        .enumerate()
        .map(|(i, x)| (x.name.as_str(), i))
        .collect();
    let missing = count_by(cmp.missing.iter().map(String::as_str), &|x| {
        index.get(x).map_or("unknown".to_owned(), |&i| {
            let net = &a.nets[i];
            bucket(net.role, net.depth)
                .map_or("no row", |b| BUCKETS[b])
                .to_owned()
        })
    });
    render_counts(&mut s, "replay nets with no line, row", &missing);
    // Nets of the dump the replay does not use, by the class of the replay.
    let known: std::collections::HashSet<&str> = a.nets.iter().map(|n| n.name.as_str()).collect();
    let paired: std::collections::HashSet<&str> =
        pairing.by_pin.iter().map(|x| x.1.as_str()).collect();
    let extra = count_by(
        r.dump
            .nets
            .keys()
            .map(String::as_str)
            .filter(|k| !known.contains(k) && !paired.contains(k)),
        &|x| {
            a.other_nets
                .get(x)
                .map_or("matched by no replay net".to_owned(), |c| {
                    c.name().to_owned()
                })
        },
    );
    render_counts(
        &mut s,
        "dumped nets the replay does not simulate, class",
        &extra,
    );
    let nearest = table(a, cmp, By::Nearest);
    s.push_str(&render_table(
        "OpenSTA activity against the replay, grouped by the least cells from a given net",
        &nearest,
        By::Nearest,
    ));
    s.push_str(&render_worst(a, cmp));
    s.push_str(&render_power(
        &format!("power of OpenSTA ({tag}) and of sc by group"),
        refs[0],
        &refs[1..]
            .iter()
            .copied()
            .chain([("OpenSTA", &r.power)])
            .collect::<Vec<_>>(),
    ));
    // Self checks: the ports of the trace are annotated with the replayed values in both reads,
    // and in (i) every net is.
    let (ports, ports_one) =
        annotated_mismatch(a, cmp, &r.dump, &pairing, &|n| n.role == Role::Port);
    let _ = writeln!(
        s,
        "  input ports annotated from the trace with the replayed activity (density to 1e-5, \
         probability to the 0.0005 that the tool prints): {} of {} equal, {} one toggle off, {} \
         differ",
        a.nets.iter().filter(|n| n.role == Role::Port).count() - ports.len() - ports_one.len(),
        a.nets.iter().filter(|n| n.role == Role::Port).count(),
        ports_one.len(),
        ports.len()
    );
    measured.insert(
        format!("count/{name}/sta_{tag}/ports_one_toggle"),
        ports_one.len() as f64,
    );
    out.failures.extend(failures(a, tag, r, &pairing));
    if !ports.is_empty() {
        out.failures.push(format!(
            "OpenSTA {tag} {name}: {} input ports differ from the replay, first: {}",
            ports.len(),
            ports.iter().take(3).cloned().collect::<Vec<_>>().join("; ")
        ));
    }
    if tag == "gate" {
        let (all, all_one) = annotated_mismatch(a, cmp, &r.dump, &pairing, &|_| true);
        let _ = writeln!(
            s,
            "  every net of the replay annotated from the trace with the replayed activity: {} \
             differ, and {} are one toggle off (the nets: {})",
            all.len(),
            all_one.len(),
            all_one
                .iter()
                .map(|l| l.split(':').next().unwrap_or(l))
                .collect::<Vec<_>>()
                .join(", ")
        );
        measured.insert(
            format!("count/{name}/sta_gate/one_toggle_nets"),
            all_one.len() as f64,
        );
        if !all.is_empty() {
            out.failures.push(format!(
                "OpenSTA {tag} {name}: {} nets differ from the replay, first: {}",
                all.len(),
                all.iter().take(3).cloned().collect::<Vec<_>>().join("; ")
            ));
        }
    }
    for g in MEASURED_GROUPS {
        for (pi, part) in PARTS.iter().enumerate() {
            measured.insert(
                format!("power/{name}/sta_{tag}/{g}/{part}"),
                rel(r.power[g][pi], refs[0].1[g][pi]),
            );
        }
    }
    if tag == "gate" {
        // The tool against the replay with the counts: a measured difference, not a limit. The
        // limits above are against the model on the same activity.
        for g in MEASURED_GROUPS {
            for (pi, part) in PARTS.iter().enumerate() {
                measured.insert(
                    format!("counts/{name}/sta_gate/{g}/{part}"),
                    rel(r.power[g][pi], refs[1].1[g][pi]),
                );
            }
        }
    }
    let base = format!("{name}/sta_{tag}");
    measured.insert(
        format!("count/{base}/nets_with_activity"),
        cmp.est.iter().flatten().count() as f64,
    );
    measured.insert(
        format!("count/{base}/paired_by_driver_pin"),
        pairing.by_pin.len() as f64,
    );
    measured.insert(
        format!("count/{base}/annotated_pins"),
        n.annotated.len() as f64,
    );
    measured.insert(
        format!("count/{base}/unannotated_pins"),
        n.unannotated.len() as f64,
    );
    measured.insert(
        format!("count/{base}/parasitics_unannotated_drivers"),
        r.spef_unannotated.len() as f64,
    );
    for (k, c) in &r.lines.counts {
        measured.insert(format!("count/{base}/lines/{k}"), *c as f64);
    }
    put(
        measured,
        &format!("{base}/ports"),
        &nearest.buckets[0],
        false,
    );
    put(measured, &format!("{base}/all"), &nearest.all, true);
    put(measured, &format!("{base}/derived"), &nearest.derived, true);
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_dump_is_read_and_the_bad_lines_are_kept() {
        let text = "noise\n\
            ALL n1 sky130_fd_sc_hd__nand2_1 u1/Y 1.5e8 0.25 vcd 0.034 0.030\n\
            ALL n\\[2\\] sky130_fd_sc_hd__inv_1 u2/Y 1e7 0.5 propagated\n\
            ALL n3 cell u3/Y 1e7 nan! propagated\n\
            ALL n4 cell u4/Y\n\
            PORT in\\[0\\] 2e7 0.5 vcd\n\
            PORT bad 1 x vcd\n\
            PORT short 1\n\
            ALLERR u9/Y can not read\n\
            ALL n1 sky130_fd_sc_hd__nand2_1 u1/Y 1 0.5 vcd\n";
        let d = parse_dump(text);
        assert_eq!(d.nets.len(), 3);
        let n1 = &d.nets["n1"];
        assert!((n1.0 - 1.0 * TO_NS).abs() < 1e-18, "the later line wins");
        assert_eq!(n1.2, "vcd");
        assert!((d.nets["n[2]"].0 - 1e7 * TO_NS).abs() < 1e-18);
        assert!((d.nets["in[0]"].0 - 2e7 * TO_NS).abs() < 1e-18);
        assert_eq!(d.ports, 1);
        assert_eq!(d.pins["u2/Y"], "n[2]");
        assert_eq!(d.duplicates, ["n1"]);
        assert_eq!(d.unparsed.len(), 4);
        assert!(d.unparsed[0].contains("nan!"));
        assert!(d.unparsed[1].contains("u4/Y"));
        assert!(d.unparsed[2].contains("PORT bad"));
        assert!(d.unparsed[3].contains("PORT short"));
        assert_eq!(d.errors, ["ALLERR u9/Y can not read"]);
    }

    #[test]
    fn the_annotation_report_is_read_in_its_three_parts() {
        let text = "vcd           2\nunannotated 3\nAnnotated pins:\n  vcd a[0]\n  vcd b\n\
                    Unannotated pins:\n u1/Y\n u2/A\n u\\[1\\]/Q\nbad line here now\n";
        let lines: Vec<&str> = text.lines().collect();
        let a = parse_annotation(&lines);
        assert_eq!(
            a.summary,
            [("vcd".to_owned(), 2), ("unannotated".to_owned(), 3)]
        );
        assert_eq!(
            a.annotated,
            [
                ("vcd".to_owned(), "a[0]".to_owned()),
                ("vcd".to_owned(), "b".to_owned())
            ]
        );
        assert_eq!(a.unannotated, ["u1/Y", "u2/A", "u[1]/Q"]);
        assert_eq!(a.other, ["bad line here now"]);
        assert_eq!(summary_annotated(&a), 2);
    }

    /// A log of the shapes of the tool, as the run prints them.
    fn log(extra: &str) -> String {
        format!(
            "Warning 198: /x/netlist.v line 1, module sky130_fd_sc_hd__fill_2 not found. Creating \
             black box for FILLER_0_0.\n\
             Warning 198: /x/netlist.v line 2, module sky130_fd_sc_hd__tapvpwrvgnd_1 not found. \
             Creating black box for TAP_0.\n\
             Found 2 unannotated drivers.\n clk_i\n a[0]\n\
             Found 0 partially unannotated drivers.\n\
             Annotated 1 pin activities.\n\
             ANNOT_BEGIN\nvcd 1\nunannotated 0\nAnnotated pins:\n  vcd clk_i\nUnannotated pins:\nANNOT_END\n\
             UNITS 1e-9 1e-12\n\
             EP o[0] 1.5\nEP o[1] INF\n\
             Group                       Internal       Switching         Leakage           Total\n\
             \x20                              Power           Power           Power           Power (Watts)\n\
             ------------------------------------------------------------------------------------\n\
             Sequential           8.4e-03 2.3e-03 2.5e-08 1.0e-02  18.3%\n\
             Total                2.3e-02 3.6e-02 6.1e-08 5.9e-02 100.0%\n\
             \x20                              38.9%           61.1%            0.0%\n\
             ALL n1 cell u1/Y 1 0.5 vcd 0.1 0.1\n\
             PORT in 1 0.5 vcd\n\
             ALLERR u2/Y failed\n\
             {extra}"
        )
    }

    #[test]
    fn every_line_of_a_log_has_a_class() {
        let c = classify_log(&log(""));
        assert!(c.unknown.is_empty(), "{:?}", c.unknown);
        assert_eq!(c.counts["Warning 198"], 2);
        assert_eq!(c.counts["unannotated driver of the parasitics"], 2);
        assert_eq!(c.counts["EP endpoint slack"], 2);
        assert_eq!(c.counts["power table row"], 2);
        assert_eq!(c.counts["power table header"], 2);
        assert_eq!(c.counts["power table rule"], 1);
        assert_eq!(c.counts["power table share"], 1);
        assert_eq!(c.counts["annotation report line"], 5);
        assert_eq!(c.counts["marker"], 2);
        assert_eq!(c.counts["ALL pin activity"], 1);
        assert_eq!(c.counts["PORT port activity"], 1);
        assert_eq!(c.counts["ALLERR unreadable pin"], 1);
        assert_eq!(c.spef_count, Some(2));
        assert_eq!(c.spef_unannotated, ["clk_i", "a[0]"]);
        assert_eq!(c.annotated_pins, Some(1));
        assert_eq!(
            c.black_boxes.keys().cloned().collect::<Vec<_>>(),
            ["sky130_fd_sc_hd__fill_2", "sky130_fd_sc_hd__tapvpwrvgnd_1"]
        );
    }

    #[test]
    fn a_line_of_no_known_shape_is_kept_and_named() {
        let c = classify_log(&log(
            "something new 12 x\nWarning 1560: odd\n [WARNING STA-1] w\n",
        ));
        assert_eq!(c.unknown, ["something new 12 x"]);
        assert_eq!(c.diagnostics["Warning 1560"].0, 1);
        assert_eq!(c.diagnostics["[WARNING STA-1] w"].0, 1);
        // a short list of unannotated drivers leaves the rest as unknown lines
        let text = "Found 3 unannotated drivers.\n a\n b\nFound 0 partially unannotated drivers.\n";
        let c = classify_log(text);
        assert_eq!(c.spef_count, Some(3));
        assert_eq!(c.spef_unannotated.len(), 2);
        assert_eq!(c.unknown, Vec::<String>::new());
    }

    fn read_of(text: &str) -> Read {
        let lines: Vec<&str> = text
            .lines()
            .skip_while(|l| *l != "ANNOT_BEGIN")
            .skip(1)
            .take_while(|l| *l != "ANNOT_END")
            .collect();
        let log = classify_log(text);
        Read {
            dump: parse_dump(text),
            power: Power::new(),
            spef_unannotated: log.spef_unannotated.clone(),
            lines: log,
            annotation: parse_annotation(&lines),
        }
    }

    fn an() -> Analysis {
        super::super::rtl_error::test_analysis(Vec::new())
    }

    #[test]
    fn a_clean_log_has_no_failure_and_each_defect_has_one() {
        let a = an();
        let ok = read_of(&log(""));
        let pairing = pair(&a, &ok.dump);
        // the ALLERR line of the helper log is a failure by itself
        let base = failures(&a, "gate", &ok, &pairing);
        assert_eq!(base.len(), 2, "{base:?}");
        assert!(base[0].contains("ALLERR"));
        assert!(
            base[1].contains("dumped nets match no replay net"),
            "{base:?}"
        );
        let clean = log("").replace("ALLERR u2/Y failed\n", "");
        let r = read_of(&clean);
        let f = failures(&a, "gate", &r, &pair(&a, &r.dump));
        // only the dumped nets that the empty analysis does not know
        assert_eq!(f.len(), 1, "{f:?}");
        let r = read_of(&clean.replace("Annotated 1 pin", "Annotated 2 pin"));
        let f = failures(&a, "gate", &r, &pair(&a, &r.dump));
        assert!(
            f.iter()
                .any(|m| m.contains("`Annotated N pin activities` says 2")),
            "{f:?}"
        );
        let r = read_of(&clean.replace("Found 2 unannotated", "Found 3 unannotated"));
        let f = failures(&a, "gate", &r, &pair(&a, &r.dump));
        assert!(
            f.iter()
                .any(|m| m.contains("`Found N unannotated drivers` says Some(3)")),
            "{f:?}"
        );
        let r = read_of(&format!("{clean}Warning 1560: other\nnew shape\n"));
        let f = failures(&a, "gate", &r, &pair(&a, &r.dump));
        assert!(
            f.iter().any(|m| m.contains("lines of `Warning 1560`")),
            "{f:?}"
        );
        assert!(
            f.iter()
                .any(|m| m.contains("no known shape") && m.contains("new shape")),
            "{f:?}"
        );
        let r = read_of(&clean.replace("fill_2", "buf_2"));
        let f = failures(&a, "gate", &r, &pair(&a, &r.dump));
        assert!(
            f.iter()
                .any(|m| m.contains("black boxes of a library cell")),
            "{f:?}"
        );
        let r = read_of(&format!("{clean}ALL n1 cell u1/Y 1 0.5 vcd\n"));
        let f = failures(&a, "gate", &r, &pair(&a, &r.dump));
        assert!(f.iter().any(|m| m.contains("named by two lines")), "{f:?}");
        let r = read_of(&format!("{clean}ALL n9 cell u9/Y 1 x vcd\n"));
        let f = failures(&a, "gate", &r, &pair(&a, &r.dump));
        assert!(f.iter().any(|m| m.contains("do not read")), "{f:?}");
    }

    #[test]
    #[allow(
        clippy::many_single_char_names,
        reason = "a is the analysis, n and m nets, d the dump, p the pairing"
    )]
    fn a_net_the_tool_names_differently_is_paired_by_its_driver_pin() {
        let mut a = an();
        // the replay names the net `outputs_o[7]`, driven by u/HI; the tool names it net10
        let mut n = super::super::rtl_error::test_net("outputs_o[7]", 0.0);
        n.driver = Some("u/HI".to_owned());
        let mut m = super::super::rtl_error::test_net("x", 0.5);
        m.driver = Some("v/Y".to_owned());
        a.nets = vec![n, m];
        let d = parse_dump(
            "ALL net10 conb_1 u/HI 0 1 vcd\nALL x inv v/Y 5e8 0.5 vcd\nALL net11 conb_1 w/LO 0 0 vcd\n",
        );
        let p = pair(&a, &d);
        assert_eq!(p.by_pin, [("outputs_o[7]".to_owned(), "net10".to_owned())]);
        assert_eq!(p.cmp.est[0], Some((0.0, 1.0)));
        assert_eq!(p.cmp.missing, Vec::<String>::new());
        // net11 has no replay net by name or by pin: it is named and fails
        assert_eq!(p.unpaired, ["net11"]);
        // a net with no line by name and no matching pin is missing
        a.nets[0].driver = Some("other/HI".to_owned());
        let p = pair(&a, &d);
        assert_eq!(p.cmp.missing, ["outputs_o[7]"]);
        assert_eq!(p.unpaired, ["net10", "net11"]);
    }

    #[test]
    fn annotated_nets_must_carry_the_replayed_values_and_the_origin_vcd() {
        use super::super::rtl_error::{Role, test_net};
        let mut a = an();
        // the replay lasts 100 ns, so one toggle is 0.01 per ns
        a.ns = 100.0;
        let mut port = test_net("p", 0.2);
        port.role = Role::Port;
        a.nets = vec![port];
        let sel = |n: &super::super::rtl_error::NetRec| n.role == Role::Port;
        let run = |text: &str| {
            let d = parse_dump(text);
            let p = pair(&a, &d);
            annotated_mismatch(&a, &p.cmp, &d, &p, &sel)
        };
        let (bad, one) = run("PORT p 2e8 0.5 vcd\n");
        assert_eq!((bad, one), (Vec::<String>::new(), Vec::<String>::new()));
        // 0.2 per ns is 2e8 per s; a density 1e-4 off (0.01 toggles), a duty 0.001 off, an origin
        // that is not vcd, no line, two toggles off
        for text in [
            "PORT p 2.00020e8 0.5 vcd\n",
            "PORT p 2e8 0.501 vcd\n",
            "PORT p 2e8 0.5 propagated\n",
            "",
            "PORT p 1.8e8 0.5 vcd\n",
            "PORT p 2.2e8 0.5 vcd\n",
        ] {
            let (bad, one) = run(text);
            assert_eq!((bad.len(), one.len()), (1, 0), "{text}");
        }
        // within what the tool prints
        let (bad, one) = run("PORT p 2.000001e8 0.5004 vcd\n");
        assert_eq!((bad, one), (Vec::<String>::new(), Vec::<String>::new()));
        // one toggle off, either way, is its own class; with a wrong duty or origin it is bad
        for text in ["PORT p 1.9e8 0.5 vcd\n", "PORT p 2.1e8 0.5 vcd\n"] {
            let (bad, one) = run(text);
            assert_eq!((bad.len(), one.len()), (0, 1), "{text}");
        }
        let (bad, one) = run("PORT p 1.9e8 0.51 vcd\n");
        assert_eq!((bad.len(), one.len()), (1, 0));
        let (bad, one) = run("PORT p 1.9e8 0.5 propagated\n");
        assert_eq!((bad.len(), one.len()), (1, 0));
    }

    #[test]
    fn output_pins_on_no_net_are_counted_and_checked_against_the_netlist() {
        let mut a = an();
        let text = "NONET u1/Y\nNONET u2/Y\nNONET\nNONET a b\n";
        let d = parse_dump(text);
        assert_eq!(d.nonet, ["u1/Y", "u2/Y"]);
        assert_eq!(d.unparsed, ["NONET", "NONET a b"]);
        assert_eq!(classify_log(text).counts["NONET output pin on no net"], 4);
        // the netlist has 3 such pins and the dump 2: the run fails
        a.unconnected_outputs = 3;
        let r = read_of(&format!(
            "{}NONET u1/Y\nNONET u2/Y\n",
            log("").replace("ALLERR u2/Y failed\n", "")
        ));
        let f = failures(&a, "gate", &r, &pair(&a, &r.dump));
        assert!(
            f.iter()
                .any(|m| m.contains("2 output pins on no net in the dump, 3 in the netlist")),
            "{f:?}"
        );
        a.unconnected_outputs = 2;
        let f = failures(&a, "gate", &r, &pair(&a, &r.dump));
        assert!(!f.iter().any(|m| m.contains("on no net")), "{f:?}");
    }

    #[test]
    fn the_window_is_one_period_before_the_first_edge_to_the_tick_before_the_last() {
        let mut a = an();
        a.tick_fs = 1000;
        a.first_edge = 123_500;
        a.last_edge = 123_500 + 13_000 * 9;
        a.cycles = 10;
        assert_eq!(window(&a).unwrap(), (110_500, 123_500 + 13_000 * 9 - 1));
        // a first edge earlier than one period after 0 is an error, not an underflow
        a.first_edge = 5000;
        a.last_edge = 5000 + 13_000 * 9;
        assert!(
            window(&a)
                .unwrap_err()
                .to_string()
                .contains("before one period")
        );
        a.first_edge = 123_500;
        a.cycles = 0;
        assert!(window(&a).is_err());
        a.cycles = 1;
        assert!(window(&a).is_err());
        a.cycles = 10;
        a.tick_fs = 1;
        assert!(window(&a).unwrap_err().to_string().contains("not 1 ps"));
        a.tick_fs = 1000;
        a.last_edge = 100;
        assert!(window(&a).is_err());
    }
}
