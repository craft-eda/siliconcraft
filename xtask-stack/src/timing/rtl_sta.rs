//! `OpenSTA` on the traces of the replay (`bench timing-correlate --design ibex.minimal
//! --rtl-trace`).
//!
//! The reference tool reads a VCD with `read_vcd -scope`, annotates the pins it finds by name and
//! propagates the rest. Two reads on the routed netlist, for each program:
//!
//! - **(i) gate-level trace.** The routed netlist simulated with the cell models, as the exact
//!   check does. Every net is in the trace, so every net can be annotated: what is left to differ
//!   is the power model (the library tables, the slews, the groups), and the reference tool's
//!   rule for a pin the trace does not name. Its power against `power.report` of the replay, and
//!   its activity net by net against the replay (the two are equal by the exact check).
//! - **(ii) RTL trace.** The same read of the RTL trace: only the signals whose name is a name of
//!   the netlist are annotated. Its power against (a) of `rtl_error`, and its activity per net
//!   against the replay.
//!
//! The activity of every output pin is printed by a Tcl loop (`DUMP_ALL`, the `ALL` lines) with the
//! origin the tool gives it; every `ALL` line that does not read, every net that the dump names
//! twice or that the netlist does not have, every warning and every pin the replay has and the
//! dump lacks is counted and named. The window of the read is the one of the replay.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Context, Result};

use super::Tools;
use super::correlate::plain;
use super::power::{DUMP_ALL, GROUPS, rel, sta_run_raw};
use super::rtl_error::{
    Analysis, BUCKETS, By, Cmp, MEASURED_GROUPS, PARTS, Power, Program, bucket, lookup,
    render_power, render_table, render_worst, table,
};
use super::rtl_trace::SCOPE;

/// `OpenSTA` prints the activity of a pin as a density per second; ours is per ns.
const TO_NS: f64 = 1e-9;

/// What `read_vcd` and the dump gave.
#[derive(Debug, Default)]
pub(super) struct Dump {
    /// By net name: density in toggles per ns, probability and the origin the tool prints.
    pub nets: BTreeMap<String, (f64, f64, String)>,
    /// The `ALL` lines that do not read.
    pub unparsed: Vec<String>,
    /// The nets that two `ALL` lines name.
    pub duplicates: Vec<String>,
}

/// Reads the `ALL <net> <cell> <pin> <density> <duty> <origin> [<min rise slew> <min fall slew>]`
/// lines. Every line that starts with `ALL` must read.
pub(super) fn parse_dump(text: &str) -> Dump {
    let mut out = Dump::default();
    for l in text.lines() {
        let w: Vec<&str> = l.split_whitespace().collect();
        if w.first() != Some(&"ALL") {
            continue;
        }
        let ["ALL", net, _cell, _pin, d, p, origin, rest @ ..] = w.as_slice() else {
            out.unparsed.push(l.to_owned());
            continue;
        };
        let (Ok(d), Ok(p)) = (d.parse::<f64>(), p.parse::<f64>()) else {
            out.unparsed.push(l.to_owned());
            continue;
        };
        if !(rest.is_empty() || rest.len() == 2) || !d.is_finite() || !p.is_finite() {
            out.unparsed.push(l.to_owned());
            continue;
        }
        let net = plain(net);
        if out
            .nets
            .insert(net.clone(), (d * TO_NS, p, (*origin).to_owned()))
            .is_some()
        {
            out.duplicates.push(net);
        }
    }
    out
}

/// The `Warning` and `Error` lines grouped by their code (`Warning 198`), with the count and the
/// first line of each.
pub(super) fn group_diagnostics(lines: &[String]) -> BTreeMap<String, (u64, String)> {
    let mut m: BTreeMap<String, (u64, String)> = BTreeMap::new();
    for l in lines {
        let key: String = l.split(':').next().unwrap_or(l).trim().to_owned();
        let e = m.entry(key).or_insert((0, l.clone()));
        e.0 += 1;
    }
    m
}

/// What the module returns to the run.
pub(super) struct StaOut {
    pub report: String,
    pub measured: BTreeMap<String, f64>,
    pub failures: Vec<String>,
}

/// One read of a VCD.
struct Read {
    dump: Dump,
    power: Power,
    diagnostics: BTreeMap<String, (u64, String)>,
    /// What `report_activity_annotation` listed.
    annotation: Annotation,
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
        DUMP_ALL,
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
    Ok(Read {
        dump,
        power,
        diagnostics: group_diagnostics(&o.diagnostics),
        annotation,
    })
}

/// Runs both reads for every program.
///
/// # Errors
/// A tool that fails, or a trace whose tick is not a picosecond.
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
    power: &[(Power, Power, Power)],
) -> Result<StaOut> {
    let mut out = StaOut {
        report: String::new(),
        measured: BTreeMap::new(),
        failures: Vec::new(),
    };
    for (i, (a, p)) in an.iter().zip(progs).enumerate() {
        let name = &a.name;
        // `read_vcd` takes its window in the time unit of the file: Verilator writes picoseconds.
        if a.tick_fs != 1000 {
            anyhow::bail!(
                "the tick of the trace of {name} is {} fs, not 1 ps",
                a.tick_fs
            );
        }
        let period = (a.last_edge - a.first_edge) / (a.cycles - 1);
        let (pr, pa, pb) = &power[i];
        let reads = [
            (
                "gate",
                "(i) gate-level trace, every net in the trace",
                &p.gate_vcd,
                (a.first_edge - period, a.last_edge - 1),
                vec![("replay", pr)],
            ),
            (
                "rtl",
                "(ii) RTL trace, the signals that carry a name of the netlist",
                &p.rtl_vcd,
                (a.begin, a.last_edge),
                vec![("replay", pr), ("(a)", pa), ("(b)", pb)],
            ),
        ];
        for (tag, what, vcd, window, refs) in reads {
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
                "OpenSTA read_vcd of {name}, {what}: window {} to {} ps, {} output pins dumped",
                window.0,
                window.1,
                r.dump.nets.len()
            );
            out.report
                .push_str(&render_read(a, &r, &refs, tag, &mut out.measured));
            out.failures.extend(failures(name, tag, &r));
        }
    }
    Ok(out)
}

/// The failures of a read: lines that did not read.
fn failures(name: &str, tag: &str, r: &Read) -> Vec<String> {
    let mut f = Vec::new();
    if !r.dump.unparsed.is_empty() {
        f.push(format!(
            "OpenSTA {tag} {name}: {} ALL lines do not read, first: {}",
            r.dump.unparsed.len(),
            r.dump.unparsed[0]
        ));
    }
    if !r.annotation.other.is_empty() {
        f.push(format!(
            "OpenSTA {tag} {name}: {} lines of report_activity_annotation do not read, first: {}",
            r.annotation.other.len(),
            r.annotation.other[0]
        ));
    }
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
    measured: &mut BTreeMap<String, f64>,
) -> String {
    let mut s = String::new();
    let name = &a.name;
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
    let mut origins: BTreeMap<&str, u64> = BTreeMap::new();
    for (_, _, o) in r.dump.nets.values() {
        *origins.entry(o.as_str()).or_default() += 1;
    }
    let _ = writeln!(
        s,
        "  origin of the activity of the {} dumped nets (the driver pin of each): {origins:?}",
        r.dump.nets.len()
    );
    let _ = writeln!(
        s,
        "  lines that do not read: {} ALL lines, {} nets named twice",
        r.dump.unparsed.len(),
        r.dump.duplicates.len()
    );
    for (k, (c, first)) in &r.diagnostics {
        let _ = writeln!(s, "  OpenSTA printed {c} x `{k}`; first: {first}");
    }
    let get = |x: &str| r.dump.nets.get(x).map(|v| (v.0, v.1));
    let cmp: Cmp = lookup(a, &get);
    let _ = writeln!(
        s,
        "  nets of the replay with an activity line: {} of {}",
        cmp.est.iter().flatten().count(),
        a.nets.len()
    );
    // Nets of the replay the dump lacks, by their row of the tables.
    let missing = count_by(cmp.missing.iter().map(String::as_str), &|x| {
        a.nets
            .iter()
            .find(|n| n.name == x)
            .map_or("unknown".to_owned(), |n| {
                BUCKETS[bucket(n.role, n.depth)].to_owned()
            })
    });
    render_counts(&mut s, "replay nets with no line, row", &missing);
    // Nets of the dump the replay does not simulate, by the class of the replay.
    let known: std::collections::HashSet<&str> = a.nets.iter().map(|n| n.name.as_str()).collect();
    let extra = count_by(
        r.dump
            .nets
            .keys()
            .map(String::as_str)
            .filter(|k| !known.contains(k)),
        &|x| {
            a.other_nets
                .get(x)
                .map_or("not a net of the top module".to_owned(), |c| {
                    c.name().to_owned()
                })
        },
    );
    render_counts(
        &mut s,
        "dumped nets the replay does not simulate, class",
        &extra,
    );
    let nearest = table(a, &cmp, By::Nearest);
    s.push_str(&render_table(
        "OpenSTA activity against the replay, grouped by the least cells from a given net",
        &nearest,
    ));
    s.push_str(&render_worst(a, &cmp));
    s.push_str(&render_power(
        &format!("power of OpenSTA ({tag}) and of sc by group"),
        refs[0],
        &refs[1..]
            .iter()
            .copied()
            .chain([("OpenSTA", &r.power)])
            .collect::<Vec<_>>(),
    ));
    for g in MEASURED_GROUPS {
        for (pi, part) in PARTS.iter().enumerate() {
            measured.insert(
                format!("power/{name}/sta_{tag}/{g}/{part}"),
                rel(r.power[g][pi], refs[0].1[g][pi]),
            );
        }
    }
    let (w10, w2) = nearest.all.shares();
    measured.insert(
        format!("count/{name}/sta_{tag}/nets_with_activity"),
        cmp.est.iter().flatten().count() as f64,
    );
    measured.insert(
        format!("count/{name}/sta_{tag}/annotated_pins"),
        n.annotated.len() as f64,
    );
    measured.insert(format!("{name}/sta_{tag}/all/within_10"), w10);
    measured.insert(format!("{name}/sta_{tag}/all/within_2x"), w2);
    measured.insert(
        format!("{name}/sta_{tag}/derived/ratio_p50"),
        nearest.derived.ratio(0.5),
    );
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
            ALL n1 sky130_fd_sc_hd__nand2_1 u1/Y 1 0.5 vcd\n";
        let d = parse_dump(text);
        assert_eq!(d.nets.len(), 2);
        let n1 = &d.nets["n1"];
        assert!((n1.0 - 1.0 * TO_NS).abs() < 1e-18, "the later line wins");
        assert_eq!(n1.2, "vcd");
        assert!((d.nets["n[2]"].0 - 1e7 * TO_NS).abs() < 1e-18);
        assert_eq!(d.duplicates, ["n1"]);
        assert_eq!(d.unparsed.len(), 2);
        assert!(d.unparsed[0].contains("nan!"));
        assert!(d.unparsed[1].contains("u4/Y"));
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
    }

    #[test]
    fn diagnostics_are_grouped_by_code() {
        let lines: Vec<String> = [
            "Warning 198: a",
            "Warning 198: b",
            "Warning 1560: c",
            "Error 7: d",
        ]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
        let g = group_diagnostics(&lines);
        assert_eq!(g["Warning 198"], (2, "Warning 198: a".to_owned()));
        assert_eq!(g["Warning 1560"].0, 1);
        assert_eq!(g["Error 7"].0, 1);
    }
}
