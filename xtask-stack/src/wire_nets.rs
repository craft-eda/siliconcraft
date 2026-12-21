//! `cargo xtask wire-nets`: the table of the nets of one routed and extracted design that
//! `cargo xtask wire-fit` reads, a row per net with its sinks, the length of its minimum
//! Steiner tree, its routed length and its extracted capacitance.
//!
//! The table is made from four files of one routed design:
//!
//! - the estimate (`io.write_spef` of the routed design before the extraction, at the knobs of
//!   the flow): the nets, their pins and which nets have a wire;
//! - the lengths (the same with 1 fF and 1 kOhm per um, no table by length and the detour
//!   factor 1, so the capacitance of a net is the length of its minimum Steiner tree in um);
//! - the extraction (`io.write_spef` after `route.extract`, at the knobs of the estimate): the
//!   extracted capacitance, ground and coupling;
//! - the routed DEF (`io.write_def`): the routed length of each net and `USE CLOCK`.
//!
//! With `--checkpoint` the command writes the four files itself: it runs `siliconcraft` twice on
//! the checkpoint of the routed design (the flow `cargo xtask bench corpus pnr --stop-after
//! antenna` keeps it), once at the knobs given with `--set` and once at the knobs of the
//! lengths, into `--work`. Without it the four files are given.
//!
//! A net is a row when the estimate gives it a driver (an output pin or an input port), a sink
//! and a wire (a resistor), and the extraction and the routed DEF have it; the nets that the
//! DEF lacks are counted and named in the output. A net that the extraction could not use
//! is written by `io.write_spef` with its estimate; it is found by totals equal to the
//! estimate's and marked in the column `fallback`. Nets are matched by name with the escapes
//! removed. The numbers are written with six significant digits.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use clap::Args;
use sc_def::model::{Def, NetUse};
use sc_spef::{SpefConn, SpefDir, SpefNet};

use crate::timing::route_items;
use crate::wire_rc_fit::key;

/// The knobs of the lengths: every wire has 1 fF and 1 kOhm per um, no table by length, no sink
/// stub and the detour factor 1, so the capacitance of a net in fF is its Steiner length in um.
pub const LENGTH_KNOBS: [&str; 9] = [
    "wire.signal_c_ff_per_um=1.0",
    "wire.signal_r_kohm_per_um=1.0",
    "wire.clock_c_ff_per_um=1.0",
    "wire.clock_r_kohm_per_um=1.0",
    "wire.signal_c_table=\"none\"",
    "wire.signal_detour_by_sinks=[\"1:1\"]",
    "wire.signal_r_by_length=[]",
    "wire.signal_r_sink_kohm=0.0",
    "wire.signal_c_sink_ff=0.0",
];

/// Two totals within this many fF and kOhm are the same network: the estimate that
/// `io.write_spef` writes for a net whose extraction was not usable.
const SAME: (f64, f64) = (1e-9, 1e-12);

/// The options of the command.
#[derive(Args, Debug)]
pub struct Options {
    /// The checkpoint of the routed design before the extraction. The command then writes the
    /// four files into `--work` with `--sc`; give this or the four files.
    #[arg(long, requires_all = ["rules", "sc", "work"], conflicts_with_all = ["estimate", "lengths", "extracted", "routed"])]
    pub checkpoint: Option<PathBuf>,
    /// The rules file of `route.extract`.
    #[arg(long)]
    pub rules: Option<PathBuf>,
    /// The `siliconcraft` binary.
    #[arg(long)]
    pub sc: Option<PathBuf>,
    /// The folder of the files and logs of the two runs.
    #[arg(long)]
    pub work: Option<PathBuf>,
    /// A knob of the estimate and the extraction, `NAME=VALUE` (the timing knobs of the flow);
    /// once per knob.
    #[arg(long = "set", value_name = "NAME=VALUE")]
    pub set: Vec<String>,
    /// The threads of each run.
    #[arg(long, default_value_t = 8)]
    pub threads: usize,
    /// The SPEF of the estimate.
    #[arg(long, requires_all = ["lengths", "extracted", "routed"])]
    pub estimate: Option<PathBuf>,
    /// The SPEF of the estimate at the knobs of the lengths.
    #[arg(long)]
    pub lengths: Option<PathBuf>,
    /// The SPEF of the extraction.
    #[arg(long)]
    pub extracted: Option<PathBuf>,
    /// The routed DEF.
    #[arg(long)]
    pub routed: Option<PathBuf>,
    /// The table to write.
    #[arg(long)]
    pub out: PathBuf,
}

/// One net of the table.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    /// The name with the escapes removed.
    pub net: String,
    /// `USE CLOCK` in the routed DEF.
    pub clock: bool,
    /// The net has a port.
    pub port: bool,
    /// The pins and ports of the net but its driver.
    pub sinks: usize,
    /// The length of the minimum Steiner tree in um.
    pub steiner_um: f64,
    /// The length of the routed wires in um.
    pub routed_um: f64,
    /// The extracted capacitance in fF, ground and coupling.
    pub c_ext: f64,
    /// The extraction of the net was not usable: its network is the estimate.
    pub fallback: bool,
}

/// The routed wires of a net of the DEF: their length in DEF database units and `USE CLOCK`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Routed {
    /// The length of the wire segments.
    pub dbu: i64,
    /// `USE CLOCK`.
    pub clock: bool,
}

/// The routed nets of a DEF by name, and its database units per um.
///
/// # Errors
/// A DEF without `UNITS DISTANCE MICRONS`.
pub fn routes(def: &Def) -> Result<(BTreeMap<String, Routed>, f64)> {
    let dbu = def
        .dbu
        .as_ref()
        .context("the routed DEF has no UNITS DISTANCE MICRONS")?
        .value;
    let mut out = BTreeMap::new();
    for n in def.nets.as_deref().unwrap_or_default() {
        let mut r = Routed {
            dbu: 0,
            clock: n.use_ == Some(NetUse::Clock),
        };
        route_items(n, |_, len| r.dbu += i64::from(len), || {});
        let name = n.name.value.name.replace('\\', "");
        let name = match n.name.value.bit {
            Some(b) => format!("{name}[{b}]"),
            None => name,
        };
        out.insert(name, r);
    }
    Ok((out, f64::from(dbu)))
}

/// Whether the estimate gives the net a driver: an output pin or an input port.
fn driven(n: &SpefNet) -> bool {
    n.conns.iter().any(|c| match c {
        SpefConn::Pin { dir, .. } => *dir == SpefDir::Output,
        SpefConn::Port { dir, .. } => *dir == SpefDir::Input,
    })
}

/// The capacitance of a net in fF: its capacitors in file order.
fn cap(n: &SpefNet) -> f64 {
    n.caps.iter().map(|c| c.ff).sum()
}

/// The resistance of a net in kOhm: its resistors in file order.
fn res(n: &SpefNet) -> f64 {
    n.res.iter().map(|r| r.2).sum()
}

/// The nets of a file by name.
fn by_name<'a>(nets: &'a [SpefNet], what: &str) -> Result<BTreeMap<String, &'a SpefNet>> {
    let mut out = BTreeMap::new();
    for n in nets {
        if out.insert(key(n), n).is_some() {
            bail!(
                "two nets of the {what} have the name `{}` once the escapes are removed",
                key(n)
            );
        }
    }
    Ok(out)
}

/// The table: a row per net of `estimate` with a driver, a sink and a wire that `extracted`
/// and `routed` have, in the order of `estimate`, and the names of the nets left out because
/// the routed DEF has no net of their name (a net without wires is in the DEF and is a row).
///
/// # Errors
/// Two nets of one name in a file, or a net of the estimate that `lengths` lacks.
pub fn table(
    estimate: &[SpefNet],
    lengths: &[SpefNet],
    extracted: &[SpefNet],
    routed: &BTreeMap<String, Routed>,
    dbu_per_um: f64,
) -> Result<(Vec<Row>, Vec<String>)> {
    let lengths = by_name(lengths, "lengths")?;
    let mut unrouted = Vec::new();
    let extracted = by_name(extracted, "extraction")?;
    let mut out = Vec::new();
    for n in estimate {
        if !driven(n) || n.conns.len() < 2 || n.res.is_empty() {
            continue;
        }
        let name = key(n);
        let Some(x) = extracted.get(&name) else {
            continue;
        };
        let len = lengths
            .get(&name)
            .with_context(|| format!("net `{name}` of the estimate is not in the lengths"))?;
        let Some(r) = routed.get(&name).copied() else {
            unrouted.push(name);
            continue;
        };
        let c_ext = cap(x);
        #[allow(
            clippy::cast_precision_loss,
            reason = "a length in DBU, far below 2^52"
        )]
        out.push(Row {
            clock: r.clock,
            port: n.conns.iter().any(|c| matches!(c, SpefConn::Port { .. })),
            sinks: n.conns.len() - 1,
            steiner_um: cap(len),
            routed_um: r.dbu as f64 / dbu_per_um,
            c_ext,
            fallback: (c_ext - cap(n)).abs() < SAME.0 && (res(x) - res(n)).abs() < SAME.1,
            net: name,
        });
    }
    Ok((out, unrouted))
}

/// A number with six significant digits, in the shortest text that reads back as it.
fn six(v: f64) -> String {
    format!("{v:.5e}")
        .parse::<f64>()
        .map_or_else(|_| v.to_string(), |r| r.to_string())
}

/// The text of the table: a header and a line per row, tab separated.
#[must_use]
pub fn text(rows: &[Row]) -> String {
    let mut out = "net\tclock\tport\tsinks\tsteiner_um\trouted_um\tc_ext\tfallback\n".to_owned();
    for r in rows {
        let _ = writeln!(
            out,
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
            r.net,
            u8::from(r.clock),
            u8::from(r.port),
            r.sinks,
            six(r.steiner_um),
            six(r.routed_um),
            six(r.c_ext),
            u8::from(r.fallback),
        );
    }
    out
}

/// The script of the estimate, the routed DEF and the extraction of the checkpoint `ck`, into
/// `work`.
#[must_use]
pub fn script_flow(ck: &Path, rules: &Path, work: &Path) -> String {
    format!(
        "checkpoint.load {}\n\
         io.write_spef -path {} -label estimate\n\
         io.write_def -out {} -def_version 5.8 -label routed\n\
         route.extract -rules {} -label extract\n\
         io.write_spef -path {} -label extracted\n",
        ck.display(),
        work.join("estimate.spef").display(),
        work.join("routed.def").display(),
        rules.display(),
        work.join("extracted.spef").display(),
    )
}

/// The script of the lengths of the checkpoint `ck`, into `work`.
#[must_use]
pub fn script_lengths(ck: &Path, work: &Path) -> String {
    format!(
        "checkpoint.load {}\nio.write_spef -path {} -label lengths\n",
        ck.display(),
        work.join("lengths.spef").display(),
    )
}

/// Runs `sc` on the script `text` in `work` with the knobs `set`.
fn run_sc(sc: &Path, work: &Path, tag: &str, text: &str, set: &[String]) -> Result<()> {
    let tcl = work.join(format!("{tag}.tcl"));
    std::fs::write(&tcl, text).with_context(|| format!("write {}", tcl.display()))?;
    let out = Command::new(sc)
        .arg("run")
        .arg(&tcl)
        .args(["--color", "never", "--run-dir"])
        .arg(work.join(format!("run-{tag}")))
        .args(set.iter().flat_map(|k| ["--set", k.as_str()]))
        .output()
        .with_context(|| format!("cannot run {}", sc.display()))?;
    let log = work.join(format!("{tag}.log"));
    std::fs::write(&log, [out.stdout, out.stderr].concat())?;
    if !out.status.success() {
        bail!(
            "{} failed ({}), see {}",
            sc.display(),
            out.status,
            log.display()
        );
    }
    Ok(())
}

/// The nets of a SPEF file.
fn read_spef(p: &Path) -> Result<Vec<SpefNet>> {
    let data = std::fs::read(p).with_context(|| format!("read {}", p.display()))?;
    let (parsed, _) = sc_spef::read(&data, &p.display().to_string())
        .map_err(|d| anyhow::anyhow!("{}: {}", p.display(), d[0].message))?;
    Ok(parsed.nets)
}

/// Runs the command.
///
/// # Errors
/// A run of `siliconcraft` that fails, an unreadable file, or a table with no row.
pub fn run(opt: &Options) -> Result<()> {
    let files = if let (Some(ck), Some(rules), Some(sc), Some(work)) =
        (&opt.checkpoint, &opt.rules, &opt.sc, &opt.work)
    {
        std::fs::create_dir_all(work).with_context(|| format!("create {}", work.display()))?;
        let work = work.canonicalize()?;
        let threads = format!("run.threads={}", opt.threads);
        let mut set = opt.set.clone();
        set.push(threads.clone());
        run_sc(sc, &work, "flow", &script_flow(ck, rules, &work), &set)?;
        set.extend(LENGTH_KNOBS.iter().map(|k| (*k).to_owned()));
        run_sc(sc, &work, "lengths", &script_lengths(ck, &work), &set)?;
        [
            work.join("estimate.spef"),
            work.join("lengths.spef"),
            work.join("extracted.spef"),
            work.join("routed.def"),
        ]
    } else if let (Some(e), Some(l), Some(x), Some(r)) =
        (&opt.estimate, &opt.lengths, &opt.extracted, &opt.routed)
    {
        [e.clone(), l.clone(), x.clone(), r.clone()]
    } else {
        bail!("give --checkpoint, or --estimate, --lengths, --extracted and --routed");
    };
    let [estimate, lengths, extracted, routed] = files;
    let bytes = std::fs::read(&routed).with_context(|| format!("read {}", routed.display()))?;
    let (def, _) = sc_def::read(&bytes, &routed.display().to_string())
        .map_err(|d| anyhow::anyhow!("{}: {}", routed.display(), d[0].message))?;
    let (wires, dbu) = routes(&def)?;
    let (rows, unrouted) = table(
        &read_spef(&estimate)?,
        &read_spef(&lengths)?,
        &read_spef(&extracted)?,
        &wires,
        dbu,
    )?;
    if rows.is_empty() {
        bail!("no net is in the estimate and in the extraction");
    }
    std::fs::write(&opt.out, text(&rows))
        .with_context(|| format!("write {}", opt.out.display()))?;
    let data = rows
        .iter()
        .filter(|r| !r.clock && !r.port && !r.fallback)
        .count();
    if let Some(first) = unrouted.first() {
        println!(
            "{} nets of the estimate are not in the routed DEF and are left out (first: {first})",
            unrouted.len()
        );
    }
    println!(
        "{} nets, {data} data nets (no clock net, no port, extraction usable); wrote {}",
        rows.len(),
        opt.out.display()
    );
    Ok(())
}

#[cfg(test)]
#[allow(clippy::float_cmp, reason = "hand values in numeric tests")]
mod tests {
    use super::*;

    /// A net of a test file: name, conns, capacitors, resistors.
    type TestNet<'a> = (&'a str, &'a [&'a str], &'a [f64], &'a [f64]);

    /// A SPEF of the nets `(name, conns, caps, resistors)`: a conn is `P name dir` or
    /// `I inst:pin dir`.
    fn spef(nets: &[TestNet<'_>]) -> Vec<SpefNet> {
        let mut t = "*SPEF \"IEEE 1481-1998\"\n*DESIGN \"d\"\n*DATE \"x\"\n*VENDOR \"x\"\n\
                     *PROGRAM \"x\"\n*VERSION \"1\"\n*DESIGN_FLOW \"x\"\n*DIVIDER /\n*DELIMITER :\n\
                     *BUS_DELIMITER [ ]\n*T_UNIT 1 PS\n*C_UNIT 1 FF\n*R_UNIT 1 KOHM\n*L_UNIT 1 HENRY\n\n"
            .to_owned();
        for (name, conns, caps, res) in nets {
            let total: f64 = caps.iter().sum();
            let _ = writeln!(t, "*D_NET {name} {total}\n*CONN");
            for c in *conns {
                let _ = writeln!(t, "*{c}");
            }
            t.push_str("*CAP\n");
            for (i, c) in caps.iter().enumerate() {
                let _ = writeln!(t, "{} {name}:{} {c}", i + 1, i + 1);
            }
            t.push_str("*RES\n");
            for (i, r) in res.iter().enumerate() {
                let _ = writeln!(t, "{} {name}:{} {name}:{} {r}", i + 1, i + 1, i + 2);
            }
            t.push_str("*END\n\n");
        }
        sc_spef::read(t.as_bytes(), "t.spef")
            .unwrap_or_else(|d| panic!("{}", d[0].message))
            .0
            .nets
    }

    const DEF: &str = "VERSION 5.8 ;\nDIVIDERCHAR \"/\" ;\nBUSBITCHARS \"[]\" ;\nDESIGN d ;\n\
        UNITS DISTANCE MICRONS 2000 ;\nDIEAREA ( 0 0 ) ( 100000 100000 ) ;\n\
        NETS 5 ;\n\
        - a ( u1 Y ) ( u2 A ) + USE SIGNAL\n  + ROUTED met1 ( 0 0 ) ( 4000 0 ) via1 ( * 2000 )\n    NEW met2 ( 4000 2000 ) ( 6000 * ) ;\n\
        - ck ( u0 Y ) ( u1 CK ) + USE CLOCK\n  + ROUTED met1 ( 0 0 ) ( 0 1000 ) ;\n\
        - open ( u3 Y ) ( u4 A ) + USE SIGNAL ;\n\
        - in ( u6 A ) + USE SIGNAL ;\n\
        - kept ( u11 Y ) ( u8 D ) + USE SIGNAL ;\n\
        END NETS\nEND DESIGN\n";

    fn def_routes() -> (BTreeMap<String, Routed>, f64) {
        let (def, _) = sc_def::read(DEF.as_bytes(), "t.def").unwrap();
        routes(&def).unwrap()
    }

    #[test]
    fn the_routed_length_is_the_sum_of_the_segments_in_database_units() {
        let (r, dbu) = def_routes();
        assert_eq!(dbu, 2000.0);
        // 4000 on met1, 2000 up after the via, 2000 on met2.
        assert_eq!(
            r["a"],
            Routed {
                dbu: 8000,
                clock: false
            }
        );
        assert_eq!(
            r["ck"],
            Routed {
                dbu: 1000,
                clock: true
            }
        );
        assert_eq!(r["open"], Routed::default());
    }

    #[test]
    fn a_row_has_the_lengths_and_the_extracted_capacitance_of_its_net() {
        let pins: &[&str] = &["I u1:Y O", "I u2:A I", "I u5:B I"];
        let est = spef(&[
            ("a", pins, &[0.5, 0.25], &[0.1, 0.2]),
            ("ck", &["I u0:Y O", "I u1:CK I"], &[0.3], &[0.1]),
            ("in", &["P in I", "I u6:A I"], &[0.2], &[0.1]),
            // No driver, no sink, no wire and no extraction: no row.
            ("nodrv", &["I u7:A I", "I u8:A I"], &[0.2], &[0.1]),
            ("nosink", &["I u7:Y O"], &[0.2], &[0.1]),
            ("nowire", &["I u9:Y O", "I u8:B I"], &[0.2], &[]),
            ("noext", &["I u10:Y O", "I u8:C I"], &[0.2], &[0.1]),
            // The extraction gives this net the estimate back.
            ("kept", &["I u11:Y O", "I u8:D I"], &[0.4], &[0.3]),
            ("gone", &["I u12:Y O", "I u8:E I"], &[0.4], &[0.3]),
        ]);
        let one: &[&str] = &["I x:Y O", "I y:A I"];
        let lengths = spef(&[
            ("a", pins, &[3.0, 1.5], &[1.0]),
            ("ck", one, &[0.5], &[1.0]),
            ("in", one, &[2.0], &[1.0]),
            ("nodrv", one, &[1.0], &[1.0]),
            ("nosink", one, &[1.0], &[1.0]),
            ("nowire", one, &[1.0], &[1.0]),
            ("noext", one, &[1.0], &[1.0]),
            ("kept", one, &[7.0], &[1.0]),
            ("gone", one, &[2.0], &[1.0]),
        ]);
        let ext = spef(&[
            ("kept", one, &[0.4], &[0.3]),
            ("gone", one, &[0.9], &[0.2]),
            ("in", one, &[0.3], &[0.2]),
            ("ck", one, &[0.6], &[0.2]),
            ("a", one, &[0.7, 0.2, 0.1], &[0.5]),
            ("nodrv", one, &[1.0], &[1.0]),
            ("nosink", one, &[1.0], &[1.0]),
            ("nowire", one, &[1.0], &[1.0]),
        ]);
        let (routed, dbu) = def_routes();
        let (rows, unrouted) = table(&est, &lengths, &ext, &routed, dbu).unwrap();
        let names: Vec<&str> = rows.iter().map(|r| r.net.as_str()).collect();
        assert_eq!(names, ["a", "ck", "in", "kept"]);
        // Not in the DEF: left out and named, never a row with no routed length.
        assert_eq!(unrouted, ["gone"]);
        assert_eq!(
            rows[0],
            Row {
                net: "a".to_owned(),
                clock: false,
                port: false,
                sinks: 2,
                steiner_um: 4.5,
                routed_um: 4.0,
                c_ext: 0.7 + 0.2 + 0.1,
                fallback: false,
            }
        );
        assert!(rows[1].clock && !rows[1].port && !rows[1].fallback);
        assert_eq!((rows[1].sinks, rows[1].routed_um), (1, 0.5));
        assert!(rows[2].port && !rows[2].clock);
        // In the DEF without wires: no routed length.
        assert_eq!(rows[2].routed_um, 0.0);
        assert!(rows[3].fallback);
        assert_eq!(rows[3].steiner_um, 7.0);
    }

    #[test]
    fn a_net_the_lengths_lack_and_a_name_given_twice_are_errors() {
        let one: &[&str] = &["I x:Y O", "I y:A I"];
        let est = spef(&[("a", one, &[0.5], &[0.1])]);
        let (routed, dbu) = def_routes();
        let e = table(&est, &[], &est, &routed, dbu).unwrap_err();
        assert!(
            e.to_string()
                .contains("net `a` of the estimate is not in the lengths"),
            "{e}"
        );
        let twice = [est.clone(), est.clone()].concat();
        let e = table(&est, &est, &twice, &routed, dbu).unwrap_err();
        assert!(
            e.to_string()
                .contains("two nets of the extraction have the name `a`"),
            "{e}"
        );
    }

    #[test]
    fn the_text_is_what_wire_fit_reads_with_six_significant_digits() {
        let rows = [Row {
            net: "a[3]".to_owned(),
            clock: false,
            port: true,
            sinks: 2,
            steiner_um: 13.916_000_4,
            routed_um: 1.0 / 3.0,
            c_ext: 0.000_012_345_678,
            fallback: true,
        }];
        assert_eq!(
            text(&rows),
            "net\tclock\tport\tsinks\tsteiner_um\trouted_um\tc_ext\tfallback\n\
             a[3]\t0\t1\t2\t13.916\t0.333333\t0.0000123457\t1\n"
        );
        assert_eq!(six(0.0), "0");
        assert_eq!(six(123_456_789.0), "123457000");
    }

    #[test]
    fn the_lengths_are_written_at_the_factor_one_and_without_a_table() {
        assert!(LENGTH_KNOBS.contains(&"wire.signal_detour_by_sinks=[\"1:1\"]"));
        assert!(LENGTH_KNOBS.contains(&"wire.signal_c_table=\"none\""));
        let s = script_flow(
            Path::new("/c/r.sckpt"),
            Path::new("/k/x.rules"),
            Path::new("/w"),
        );
        let lines: Vec<&str> = s.lines().collect();
        assert_eq!(
            lines,
            [
                "checkpoint.load /c/r.sckpt",
                "io.write_spef -path /w/estimate.spef -label estimate",
                "io.write_def -out /w/routed.def -def_version 5.8 -label routed",
                "route.extract -rules /k/x.rules -label extract",
                "io.write_spef -path /w/extracted.spef -label extracted",
            ]
        );
        assert_eq!(
            script_lengths(Path::new("/c/r.sckpt"), Path::new("/w")),
            "checkpoint.load /c/r.sckpt\nio.write_spef -path /w/lengths.spef -label lengths\n"
        );
    }
}
