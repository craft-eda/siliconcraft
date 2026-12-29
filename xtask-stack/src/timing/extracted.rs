//! The correlation of extracted parasitics (`bench timing-correlate --parasitics extracted`):
//! our extraction (`route.extract`) of the routed reference run of `ibex.minimal` against the
//! `OpenRCX` SPEF of that run, per net, and the endpoint slack of our timer reading our
//! networks against `OpenSTA` reading the `OpenRCX` SPEF.
//!
//! Per net the total capacitance (ground and coupling, as the extraction folds coupling into
//! ground) and the total resistance are compared by name; the report gives the distribution of
//! the relative error, the worst nets with their wire length and layers (from the DEF that
//! `siliconcraft` wrote with the wires it read), the nets of one side only, the nets with a pin on no
//! node, and the relative error by the layer with most wire and by length. Endpoint slacks of
//! `siliconcraft` (stored networks only, `timing.wire = none`) are compared with `OpenSTA` reading the
//! reference SPEF, and `OpenSTA` reading our SPEF is compared with both, to tell the timer
//! from the extraction.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use super::correlate::{Script, parse_tool, sc_endpoints, script};
use super::stats::{match_by_name, median, quantile, spearman};
use super::terms;
use super::{Tools, metric, run_sc, run_tcl};

pub(super) const DESIGN: &str = "ibex.minimal";
pub(super) const TOP: &str = "ibex_minimal_synth";
pub(super) const FLOW: &str = "bench/flows/timing-correlate-extracted.toml";
pub(super) const LIMITS: &str = "bench/reference/timing.toml";
const RULES: &str = "crates/sc-rcx-rules/data/sky130hd-rcx_patterns.rules";
const FOLDER: &str = "bench/reference/ibex-routed";

/// How many nets the worst-net tables list.
const WORST: usize = 10;

/// The limits of the first run (`[[extracted]]` of `bench/reference/timing.toml`), chosen as
/// the measured value with a margin; see the file for the rule.
#[derive(Debug, Deserialize)]
struct Limits {
    name: String,
    /// The median of the relative error of the net capacitance, at most.
    c_median_rel: f64,
    /// The 99th percentile of the same, at most.
    c_p99_rel: f64,
    /// The median of the relative error of the net resistance, at most.
    r_median_rel: f64,
    /// The 99th percentile of the same, at most.
    r_p99_rel: f64,
    /// The median absolute difference of the endpoint slacks in ps, `siliconcraft` against `OpenSTA`
    /// with the reference SPEF, at most.
    slack_median_abs_ps: f64,
    /// The largest absolute difference of the same, at most.
    slack_max_abs_ps: f64,
    /// The median absolute difference of the endpoint slacks in ps, `OpenSTA` with our SPEF
    /// against `OpenSTA` with the reference SPEF (the extraction alone), at most.
    sta_median_abs_ps: f64,
    /// The 99th percentile of the same, at most.
    sta_p99_abs_ps: f64,
    /// The largest absolute difference of the same, at most.
    sta_max_abs_ps: f64,
    /// Spearman's rho of the same, at least.
    slack_rho: f64,
    /// The share of the nets of either side that the other side does not have by name, at most.
    unmatched_share_max: f64,
    /// The nets of ours with a pin or port that no capacitor or resistor names, at most.
    loose_max: u64,
    /// The nets timed with the estimate because their stored network is not usable
    /// (`TIM0424`), at most.
    unusable_max: u64,
    /// The nets of `ours.spef` written from the Steiner estimate (`io.spef.estimated`), at
    /// most.
    estimated_max: u64,
    /// The partially annotated drivers `OpenSTA` reports with our SPEF, at most.
    partial_ours_max: u64,
    /// The nets of ours that the comparison of the terms cannot match with a net of `OpenRCX` or
    /// with its terms, at most.
    terms_unmatched_max: u64,
    /// The limits of each term of the capacitance over all nets, by term name.
    #[serde(default)]
    terms: BTreeMap<String, terms::TermLimit>,
    /// The limits of each class of nets, by class name.
    #[serde(default)]
    classes: BTreeMap<String, terms::ClassLimit>,
}

#[derive(Debug, Deserialize)]
struct LimitsFile {
    #[serde(default)]
    extracted: Vec<Limits>,
}

/// The totals of one net of a SPEF file.
#[derive(Debug, Clone, Default)]
pub(super) struct Tot {
    pub(super) c: f64,
    pub(super) r: f64,
    nodes: usize,
    /// Pins and ports of `*CONN` that no capacitor or resistor names.
    loose: Vec<String>,
}

fn key(name: &str, bit: Option<i32>) -> String {
    bit.map_or_else(|| name.to_owned(), |b| format!("{name}[{b}]"))
}

pub(super) fn totals(file: &Path) -> Result<BTreeMap<String, Tot>> {
    let bytes = std::fs::read(file).with_context(|| format!("cannot read {}", file.display()))?;
    let (spef, _) = sc_spef::read(&bytes, &file.display().to_string())
        .map_err(|d| anyhow::anyhow!("{}: {}", file.display(), d[0].message))?;
    let mut out = BTreeMap::new();
    for n in &spef.nets {
        let mut named: BTreeSet<String> = BTreeSet::new();
        for c in &n.caps {
            named.insert(format!("{:?}", c.a));
        }
        for (a, b, _) in &n.res {
            named.insert(format!("{a:?}"));
            named.insert(format!("{b:?}"));
        }
        let loose = n
            .conns
            .iter()
            .map(|c| match c {
                sc_spef::SpefConn::Pin { inst, pin, .. } => (
                    format!(
                        "{:?}",
                        sc_spef::SpefNode::Pin {
                            inst: inst.clone(),
                            pin: pin.clone()
                        }
                    ),
                    format!("{inst}/{pin}"),
                ),
                sc_spef::SpefConn::Port { name, .. } => (
                    format!("{:?}", sc_spef::SpefNode::Port(name.clone())),
                    format!("port {name}"),
                ),
            })
            .filter(|(k, _)| !named.contains(k))
            .map(|(_, v)| v)
            .collect();
        out.insert(
            key(&n.name, n.bit),
            Tot {
                c: n.caps.iter().map(|c| c.ff).sum(),
                r: n.res.iter().map(|r| r.2).sum(),
                nodes: named.len(),
                loose,
            },
        );
    }
    Ok(out)
}

/// The wire of one net: length in um by layer, and vias.
#[derive(Debug, Default, Clone)]
pub(super) struct Wire {
    by_layer: BTreeMap<String, f64>,
    /// The vias of the net.
    pub(super) vias: usize,
    /// True when the net has a non-default rule, so its wires may be wider than the default
    /// width of their layer.
    pub(super) ndr: bool,
}

impl Wire {
    pub(super) fn length(&self) -> f64 {
        self.by_layer.values().sum()
    }

    /// The layer with the most wire.
    pub(super) fn main_layer(&self) -> String {
        self.by_layer
            .iter()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .map_or_else(|| "none".to_owned(), |(l, _)| l.clone())
    }

    fn layers(&self) -> String {
        self.by_layer
            .iter()
            .map(|(l, v)| format!("{l} {v:.1}"))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// The routed wires of a DEF net: `seg` gets the layer and the length in DEF database units of
/// every segment between two points of a path (each path starts on its own layer), `via` is
/// called for every via.
pub(crate) fn route_items(
    net: &sc_def::model::Net,
    names: &[sc_def::model::Name],
    mut seg: impl FnMut(&str, i32),
    mut via: impl FnMut(),
) {
    use sc_def::model::{Wire as W, WireItem};
    for p in net.wiring.iter(names) {
        let W::Path { layer, items, .. } = p else {
            continue;
        };
        let mut last: Option<(i32, i32)> = None;
        for it in &items {
            if matches!(it, WireItem::Via { .. }) {
                via();
            }
            if let WireItem::Point { at, .. } = it {
                if let Some((x, y)) = last {
                    seg(&layer.value, (at.x - x).abs() + (at.y - y).abs());
                }
                last = Some((at.x, at.y));
            }
        }
    }
}

/// The wire of every routed net of a DEF that `siliconcraft` wrote: each path starts on its own layer.
fn wires(file: &Path) -> Result<BTreeMap<String, Wire>> {
    let bytes = std::fs::read(file).with_context(|| format!("cannot read {}", file.display()))?;
    let (def, _) = sc_def::read(&bytes, &file.display().to_string())
        .map_err(|d| anyhow::anyhow!("{}: {}", file.display(), d[0].message))?;
    let mut out = BTreeMap::new();
    for n in def.nets.as_deref().unwrap_or_default() {
        let mut w = Wire {
            ndr: n.ndr.is_some(),
            ..Wire::default()
        };
        route_items(
            n,
            &def.wire_names,
            |layer, len| {
                *w.by_layer.entry(layer.to_owned()).or_default() += f64::from(len) / 1000.0;
            },
            || w.vias += 1,
        );
        if !w.by_layer.is_empty() || w.vias > 0 {
            out.insert(key(&n.name.value.name, n.name.value.bit), w);
        }
    }
    Ok(out)
}

/// The port aliases of a DEF: a net whose only name for the design is the port it connects to
/// (`- net7 ( PIN outputs_o[0] ) ...`). The design reads the netlist with `assign outputs_o[0] =
/// net7`, so one electrical net has two legitimate names, the port name in the design and the
/// net name in the DEF; the reference SPEF has the second. Maps the DEF net name to the port.
fn port_aliases(def: &[u8], name: &str) -> Result<BTreeMap<String, String>> {
    use sc_def::model::NetConn;
    let (def, _) =
        sc_def::read(def, name).map_err(|d| anyhow::anyhow!("{name}: {}", d[0].message))?;
    let mut out = BTreeMap::new();
    for n in def.nets.as_deref().unwrap_or_default() {
        let own = key(&n.name.value.name, n.name.value.bit);
        for c in def.conns_of(n) {
            if let NetConn::Pin(p) = c {
                let port = key(&p.value.name, p.value.bit);
                if port != own {
                    out.insert(own.clone(), port);
                }
            }
        }
    }
    Ok(out)
}

/// `theirs` with the nets that `ours` has under the port name renamed to it.
pub(super) fn match_port_names<O, T>(
    ours: &BTreeMap<String, O>,
    theirs: BTreeMap<String, T>,
    aliases: &BTreeMap<String, String>,
) -> BTreeMap<String, T> {
    theirs
        .into_iter()
        .map(|(k, v)| match aliases.get(&k) {
            Some(port) if ours.contains_key(port) && !ours.contains_key(&k) => (port.clone(), v),
            _ => (k, v),
        })
        .collect()
}

/// The signed relative errors of `ours` against `theirs` for the nets both have, with a
/// reference above 0.
fn rel_errors(
    ours: &BTreeMap<String, Tot>,
    theirs: &BTreeMap<String, Tot>,
    of: fn(&Tot) -> f64,
) -> Vec<(String, f64, f64)> {
    ours.iter()
        .filter_map(|(k, o)| {
            let t = theirs.get(k)?;
            (of(t) > 0.0).then(|| (k.clone(), of(o), of(t)))
        })
        .collect()
}

fn distribution(label: &str, rows: &[(String, f64, f64)]) -> [f64; 4] {
    let abs: Vec<f64> = rows.iter().map(|(_, o, t)| ((o - t) / t).abs()).collect();
    let signed: Vec<f64> = rows.iter().map(|(_, o, t)| (o - t) / t).collect();
    let q = |v: &[f64], p: f64| quantile(v, p).unwrap_or(f64::NAN);
    let (m, p90, p99, max) = (
        median(&abs).unwrap_or(f64::NAN),
        q(&abs, 0.9),
        q(&abs, 0.99),
        q(&abs, 1.0),
    );
    println!(
        "  {label}: {} nets; relative error median {m:.6}, p90 {p90:.6}, p99 {p99:.6}, max {max:.6}; \
         signed median {:+.4} (positive: ours is larger)",
        rows.len(),
        median(&signed).unwrap_or(f64::NAN)
    );
    [m, p90, p99, max]
}

/// The relative error of the capacitance by group of nets, one line per group.
fn by_group(title: &str, rows: &[(String, f64, f64)], group: impl Fn(&str) -> Option<String>) {
    let mut g: BTreeMap<String, Vec<f64>> = BTreeMap::new();
    for (k, o, t) in rows {
        if let Some(name) = group(k) {
            g.entry(name).or_default().push((o - t) / t);
        }
    }
    println!("  {title} (nets, median signed relative error, median absolute):");
    for (name, v) in g {
        let abs: Vec<f64> = v.iter().map(|x| x.abs()).collect();
        println!(
            "    {name:<12} {:6} nets  {:+.4}  {:.4}",
            v.len(),
            median(&v).unwrap_or(f64::NAN),
            median(&abs).unwrap_or(f64::NAN)
        );
    }
}

/// The reference folder as plain files in `dir`.
fn unpack(root: &Path, dir: &Path) -> Result<()> {
    for name in [
        "routed.def.zst",
        "netlist.v.zst",
        "flow.sdc",
        "routed-openrcx.spef.zst",
    ] {
        let from = root.join(FOLDER).join(name);
        let file = std::fs::File::open(&from)
            .with_context(|| format!("cannot read {}", from.display()))?;
        let plain_name = name.strip_suffix(".zst").unwrap_or(name);
        let to = dir.join(plain_name);
        let out = std::fs::File::create(&to)?;
        if name == plain_name {
            std::io::copy(
                &mut std::io::BufReader::new(file),
                &mut std::io::BufWriter::new(out),
            )?;
        } else {
            zstd::stream::copy_decode(std::io::BufReader::new(file), out)
                .with_context(|| format!("cannot decompress {}", from.display()))?;
        }
    }
    Ok(())
}

/// The work folder of the routed reference run with its inputs, and the folder of the reference
/// files unpacked; runs the flow of `siliconcraft` in it.
pub(super) fn setup(t: &Tools, names: &[String], what: &str) -> Result<(PathBuf, PathBuf)> {
    setup_with(t, names, what, |_, _| Ok(t.root.join(FLOW)))
}

/// As [`setup`], with the flow `flow(work, plain)` gives, which may read the unpacked reference
/// files first.
pub(super) fn setup_with(
    t: &Tools,
    names: &[String],
    what: &str,
    flow: impl FnOnce(&Path, &Path) -> Result<PathBuf>,
) -> Result<(PathBuf, PathBuf)> {
    let work = t
        .root
        .join("out/timing")
        .join(format!("{DESIGN}-extracted"));
    setup_in(t, work, names, what, flow)
}

/// As [`setup_with`], in the work folder `work` (made new).
pub(super) fn setup_in(
    t: &Tools,
    work: PathBuf,
    names: &[String],
    what: &str,
    flow: impl FnOnce(&Path, &Path) -> Result<PathBuf>,
) -> Result<(PathBuf, PathBuf)> {
    if names.iter().any(|n| n != DESIGN) {
        bail!("{what} has the routed reference of {DESIGN} only");
    }
    if work.exists() {
        std::fs::remove_dir_all(&work)?;
    }
    std::fs::create_dir_all(work.join("in"))?;
    std::fs::create_dir_all(work.join("out"))?;
    let plain = work.join("reference");
    std::fs::create_dir_all(&plain)?;
    unpack(&t.root, &plain)?;
    for (link, to) in [
        ("design.sclib", t.sclib.clone()),
        ("netlist.v", plain.join("netlist.v")),
        ("design.sdc", plain.join("flow.sdc")),
        ("routed.def", plain.join("routed.def")),
        ("rcx_patterns.rules", t.root.join(RULES)),
    ] {
        std::os::unix::fs::symlink(to, work.join("in").join(link))?;
    }
    println!("{DESIGN}: routed reference run of {FOLDER}");
    let flow = flow(&work, &plain)?;
    run_sc(t, &work, &flow)?;
    Ok((work, plain))
}

/// Runs the correlation for the routed reference run.
#[allow(
    clippy::too_many_lines,
    clippy::many_single_char_names,
    reason = "one report: c and r are the net distributions, t the tools, o and a the sides"
)]
pub(super) fn run(t: &Tools, names: &[String]) -> Result<()> {
    let (work, plain) = setup(t, names, "--parasitics extracted")?;
    let log = std::fs::read_to_string(work.join("sc.log"))?;
    println!("  sc diagnostics of the extraction:");
    for l in log.lines().filter(|l| l.contains("EXT0")) {
        println!("    {}", l.trim());
    }
    let unusable = unusable_nets(&log);
    println!("  nets timed with the estimate for an unusable stored network: {unusable:?}");
    let estimated = metric(&work, "io.spef.estimated")?;
    println!("  nets of ours.spef written from the estimate: {estimated}");
    let ours_spef = work.join("out/ours.spef");
    let theirs_spef = plain.join("routed-openrcx.spef");
    let ours = totals(&ours_spef)?;
    let aliases = {
        let file = plain.join("routed.def");
        let bytes = std::fs::read(&file)?;
        port_aliases(&bytes, &file.display().to_string())?
    };
    let theirs = match_port_names(&ours, totals(&theirs_spef)?, &aliases);
    let wire = wires(&work.join("out/ours.def"))?;

    println!("  nets: ours {}, OpenRCX {}", ours.len(), theirs.len());
    let only_ours: Vec<&String> = ours.keys().filter(|k| !theirs.contains_key(*k)).collect();
    let only_theirs: Vec<&String> = theirs.keys().filter(|k| !ours.contains_key(*k)).collect();
    let show = |v: &[&String]| {
        v.iter()
            .take(8)
            .map(|s| s.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    println!("  only in ours: {} ({})", only_ours.len(), show(&only_ours));
    println!(
        "  only in OpenRCX: {} ({})",
        only_theirs.len(),
        show(&only_theirs)
    );
    let union = ours.len() + only_theirs.len();
    #[allow(clippy::cast_precision_loss, reason = "net counts for a ratio")]
    let unmatched_share = (only_ours.len() + only_theirs.len()) as f64 / union.max(1) as f64;
    println!(
        "  nets matched by name: {} of {union} ({} on one side only, share {unmatched_share:.4})",
        ours.len() - only_ours.len(),
        only_ours.len() + only_theirs.len()
    );
    let loose: Vec<(&String, &Tot)> = ours.iter().filter(|(_, t)| !t.loose.is_empty()).collect();
    println!(
        "  nets of ours with a pin or port on no node: {}",
        loose.len()
    );
    for (k, o) in loose.iter().take(10) {
        let tc = theirs.get(*k).map_or_else(
            || "not in OpenRCX".to_owned(),
            |t| format!("OpenRCX C {:.3} fF, {} nodes", t.c, t.nodes),
        );
        println!(
            "    {k}: pins {} ; ours C {:.3} fF, {} nodes ; {tc}",
            o.loose.join(", "),
            o.c,
            o.nodes
        );
    }

    let c_rows = rel_errors(&ours, &theirs, |t| t.c);
    let r_rows = rel_errors(&ours, &theirs, |t| t.r);
    let c = distribution("net total C", &c_rows);
    let r = distribution("net total R", &r_rows);
    let total = |m: &BTreeMap<String, Tot>, f: fn(&Tot) -> f64| -> f64 { m.values().map(f).sum() };
    let both = |f: fn(&Tot) -> f64| -> (f64, f64) {
        let (mut o, mut t) = (0.0, 0.0);
        for (k, a) in &ours {
            if let Some(b) = theirs.get(k) {
                o += f(a);
                t += f(b);
            }
        }
        (o, t)
    };
    let (co, ct) = both(|t| t.c);
    let (ro, rt) = both(|t| t.r);
    println!(
        "  sum over the common nets: C ours {co:.1} / OpenRCX {ct:.1} fF ({:+.2} %), R ours {ro:.1} / OpenRCX {rt:.1} kOhm ({:+.2} %); all nets: C {:.1} / {:.1} fF",
        100.0 * (co - ct) / ct,
        100.0 * (ro - rt) / rt,
        total(&ours, |t| t.c),
        total(&theirs, |t| t.c),
    );
    for (what, rows) in [("C", &c_rows), ("R", &r_rows)] {
        let mut w: Vec<&(String, f64, f64)> = rows.iter().collect();
        w.sort_by(|a, b| {
            ((b.1 - b.2) / b.2)
                .abs()
                .total_cmp(&((a.1 - a.2) / a.2).abs())
                .then_with(|| a.0.cmp(&b.0))
        });
        println!(
            "  {WORST} worst nets by relative error of {what} (ours / OpenRCX, length um, layers):"
        );
        for (k, o, t) in w.iter().take(WORST) {
            let (len, layers) = wire
                .get(k)
                .map_or((f64::NAN, "?".to_owned()), |w| (w.length(), w.layers()));
            println!(
                "    {k:<44} {o:10.3} / {t:10.3} ({:+.1} %)  {len:8.1} um  {layers}",
                100.0 * (o - t) / t
            );
        }
    }
    by_group("C error by the layer with most wire", &c_rows, |k| {
        wire.get(k).map(Wire::main_layer)
    });
    by_group("C error by wire length", &c_rows, |k| {
        wire.get(k).map(|w| {
            let l = w.length();
            match l {
                l if l < 10.0 => "< 10 um",
                l if l < 50.0 => "10-50 um",
                l if l < 200.0 => "50-200 um",
                _ => ">= 200 um",
            }
            .to_owned()
        })
    });

    // The terms of the capacitance of each net against the terms of OpenRCX.
    let limits: LimitsFile = toml::from_str(
        &std::fs::read_to_string(t.root.join(LIMITS))
            .with_context(|| format!("cannot read {LIMITS}"))?,
    )
    .with_context(|| format!("bad {LIMITS}"))?;
    let limit = limits.extracted.iter().find(|l| l.name == DESIGN);
    let no_terms = BTreeMap::new();
    let no_classes = BTreeMap::new();
    let term_bad = terms::report(&terms::Inputs {
        t,
        work: &work,
        def: &plain.join("routed.def"),
        rules: &t.root.join(RULES),
        terms_file: &work.join("out/terms.tsv"),
        ours: &ours,
        theirs: &theirs,
        wire: &wire,
        term_limits: limit.map_or(&no_terms, |l| &l.terms),
        class_limits: limit.map_or(&no_classes, |l| &l.classes),
        aliases: &aliases,
        unmatched_max: limit.map_or(0, |l| l.terms_unmatched_max),
        check: t.set.is_empty() && limit.is_some(),
    })?;

    // Endpoint slack.
    let liberty = t.hd.join("sky130_fd_sc_hd__tt_025C_1v80.lib");
    let netlist = plain.join("netlist.v");
    let sdc = plain.join("flow.sdc");
    let base = Script {
        lefs: &[],
        liberty: &liberty,
        corners: Vec::new(),
        corner_dir: None,
        design: &netlist,
        top: TOP,
        sdc: &sdc,
        spef: None,
        estimate: None,
        pin_caps: false,
        paths_json: None,
        power: false,
        power_pre: "",
        power_post: "",
    };
    let sta_theirs = parse_tool(&run_tcl(
        &t.sta,
        &work,
        "sta-openrcx",
        &script(&Script {
            corners: Vec::new(),
            corner_dir: None,
            spef: Some(&theirs_spef),
            ..base
        }),
    )?)?;
    let sta_ours = parse_tool(&run_tcl(
        &t.sta,
        &work,
        "sta-ours",
        &script(&Script {
            corners: Vec::new(),
            corner_dir: None,
            spef: Some(&ours_spef),
            ..base
        }),
    )?)?;
    for (tool, o) in [
        ("OpenSTA (OpenRCX SPEF)", &sta_theirs),
        ("OpenSTA (our SPEF)", &sta_ours),
    ] {
        println!(
            "  {tool}: {} endpoints, {} warnings or errors, {:?} partially annotated drivers",
            o.slack.len(),
            o.diagnostics.len(),
            o.partial
        );
        for d in o.diagnostics.iter().take(5) {
            println!("    {d}");
        }
    }
    let sc = sc_endpoints(&work.join("out/extracted/paths.json"))?;
    println!("  sc: {} endpoints", sc.slack.len());
    let mut slack = [f64::NAN; 3];
    // Median, 99th percentile and largest difference of OpenSTA on our SPEF and on theirs.
    let mut sta = [f64::NAN; 3];
    for (label, other) in [
        ("sc vs OpenSTA with the OpenRCX SPEF", &sta_theirs.slack),
        ("sc vs OpenSTA with our SPEF", &sta_ours.slack),
        (
            "OpenSTA with our SPEF vs with the OpenRCX SPEF",
            &sta_theirs.slack,
        ),
    ] {
        let first = if label.starts_with("OpenSTA") {
            &sta_ours.slack
        } else {
            &sc.slack
        };
        let m = match_by_name(first, other);
        let (a, b) = m.columns();
        let err = m.abs_errors();
        let max = err.iter().copied().fold(0.0, f64::max);
        let wns = |v: &[f64]| v.iter().copied().fold(f64::INFINITY, f64::min);
        let (rho, med) = (
            spearman(&a, &b).unwrap_or(f64::NAN),
            median(&err).unwrap_or(f64::NAN),
        );
        println!(
            "  {label}: {} common endpoints ({} only ours, {} only theirs); rho {rho:.4}, \
             median |diff| {med:.2} ps, p90 {:.2}, p99 {:.2}, max {max:.2} ps; worst slack {:.2} / {:.2} ps",
            m.pairs.len(),
            m.only_a.len(),
            m.only_b.len(),
            quantile(&err, 0.9).unwrap_or(f64::NAN),
            quantile(&err, 0.99).unwrap_or(f64::NAN),
            wns(&a),
            wns(&b)
        );
        if label.starts_with("OpenSTA with our SPEF vs") {
            sta = [med, quantile(&err, 0.99).unwrap_or(f64::NAN), max];
        }
        if label.starts_with("sc vs OpenSTA with the") {
            slack = [rho, med, max];
            let mut w: Vec<&(String, f64, f64)> = m.pairs.iter().collect();
            w.sort_by(|x, y| (y.1 - y.2).abs().total_cmp(&(x.1 - x.2).abs()));
            println!("  {WORST} largest slack differences (sc / OpenSTA, ps):");
            for (n, a, b) in w.iter().take(WORST) {
                println!("    {n:<48} {a:10.2} / {b:10.2}  ({:+.2})", a - b);
            }
        }
    }

    if !t.set.is_empty() {
        println!("  limits not checked: knobs set ({})", t.set.join(", "));
        return Ok(());
    }
    let Some(l) = limit else {
        bail!("NOT CHECKED: no [[extracted]] entry for {DESIGN} in {LIMITS}");
    };
    #[allow(clippy::cast_precision_loss, reason = "counts compared with a limit")]
    let count = |v: Option<u64>| v.map_or(f64::NAN, |v| v as f64);
    #[allow(clippy::cast_precision_loss, reason = "counts compared with a limit")]
    let lim = |v: u64| v as f64;
    let mut bad = term_bad;
    for (what, v, max) in [
        ("net C median relative error", c[0], l.c_median_rel),
        ("net C p99 relative error", c[2], l.c_p99_rel),
        ("net R median relative error", r[0], l.r_median_rel),
        ("net R p99 relative error", r[2], l.r_p99_rel),
        (
            "slack median absolute difference (ps)",
            slack[1],
            l.slack_median_abs_ps,
        ),
        (
            "slack largest absolute difference (ps)",
            slack[2],
            l.slack_max_abs_ps,
        ),
        (
            "OpenSTA slack median absolute difference, our SPEF against theirs (ps)",
            sta[0],
            l.sta_median_abs_ps,
        ),
        (
            "OpenSTA slack 99th percentile difference, our SPEF against theirs (ps)",
            sta[1],
            l.sta_p99_abs_ps,
        ),
        (
            "OpenSTA slack largest difference, our SPEF against theirs (ps)",
            sta[2],
            l.sta_max_abs_ps,
        ),
        (
            "share of nets not matched by name",
            unmatched_share,
            l.unmatched_share_max,
        ),
        (
            "nets with a pin or port on no node",
            lim(loose.len() as u64),
            lim(l.loose_max),
        ),
        (
            "nets with an unusable stored network",
            count(unusable),
            lim(l.unusable_max),
        ),
        (
            "nets of our SPEF from the estimate",
            estimated,
            lim(l.estimated_max),
        ),
        (
            "partially annotated drivers with our SPEF",
            count(sta_ours.partial),
            lim(l.partial_ours_max),
        ),
    ] {
        if v.is_nan() || v > max {
            bad.push(format!("{what} {v:.4} is above {max}"));
        }
    }
    if slack[0].is_nan() || slack[0] < l.slack_rho {
        bad.push(format!(
            "slack rho {:.4} is below {}",
            slack[0], l.slack_rho
        ));
    }
    for b in &bad {
        println!("  FAIL {b}");
    }
    if !bad.is_empty() {
        bail!("beyond the limits of {LIMITS}: {DESIGN} (extracted)");
    }
    Ok(())
}

/// The number of nets the timer times with the estimate because their stored network is not
/// usable, from the `TIM0424` note of the log; `None` when the note is not there.
fn unusable_nets(log: &str) -> Option<u64> {
    let line = log
        .lines()
        .find(|l| l.contains("nets are timed with stored parasitics; estimated:"))?;
    let before = line.split(" with a network that is not usable").next()?;
    before.rsplit(' ').next()?.parse().ok()
}

#[cfg(test)]
mod tests {
    /// The routed DEF has the supply grid as special nets that the netlist lacks; the flow
    /// declares them before the DEF is read, or the DEF read skips their wiring and the grid is
    /// no neighbour or context of the signal wires.
    #[test]
    fn the_flow_declares_the_supply_nets_before_it_reads_the_def() {
        let text = std::fs::read_to_string(crate::workspace_root().join(super::FLOW)).unwrap();
        let flow: toml::Value = toml::from_str(&text).unwrap();
        let steps = flow["step"].as_array().unwrap();
        let at = |cmd: &str| {
            steps
                .iter()
                .position(|s| s["command"].as_str() == Some(cmd))
                .unwrap_or_else(|| panic!("no step {cmd}"))
        };
        assert!(at("floorplan.supply_nets") < at("io.read_placed_def"));
        let nets = steps[at("floorplan.supply_nets")]["params"]["nets"]
            .as_array()
            .unwrap();
        let names: Vec<&str> = nets.iter().map(|n| n["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["VDD", "VSS"]);
    }

    use std::collections::BTreeMap;

    const PORT_DEF: &str = "VERSION 5.8 ;\nDIVIDERCHAR \"/\" ;\nBUSBITCHARS \"[]\" ;\nDESIGN t ;\nUNITS DISTANCE MICRONS 1000 ;\nNETS 2 ;\n- net7 ( PIN outputs_o[0] ) ( u LO ) ;\n- same ( u A ) ;\nEND NETS\nEND DESIGN\n";

    #[test]
    fn a_net_on_a_port_has_the_port_as_its_alias() {
        let a = super::port_aliases(PORT_DEF.as_bytes(), "t.def").unwrap();
        assert_eq!(a.len(), 1, "{a:?}");
        assert_eq!(a["net7"], "outputs_o[0]");
    }

    #[test]
    fn the_reference_net_takes_the_port_name_the_design_uses() {
        let tot = |c: f64| super::Tot {
            c,
            ..Default::default()
        };
        let ours = BTreeMap::from([
            ("outputs_o[0]".to_owned(), tot(1.0)),
            ("x".to_owned(), tot(2.0)),
        ]);
        let theirs = BTreeMap::from([("net7".to_owned(), tot(3.0)), ("x".to_owned(), tot(4.0))]);
        let a = super::port_aliases(PORT_DEF.as_bytes(), "t.def").unwrap();
        let m = super::match_port_names(&ours, theirs, &a);
        assert_eq!(m["outputs_o[0]"].c, 3.0);
        assert_eq!(m["x"].c, 4.0);
        assert!(!m.contains_key("net7"));
        // A design that names the net as the DEF does keeps it.
        let ours2 = BTreeMap::from([("net7".to_owned(), tot(1.0))]);
        let theirs2 = BTreeMap::from([("net7".to_owned(), tot(3.0))]);
        assert!(super::match_port_names(&ours2, theirs2, &a).contains_key("net7"));
        // A design with both names has two nets: neither is renamed onto the other.
        let ours3 = BTreeMap::from([
            ("net7".to_owned(), tot(1.0)),
            ("outputs_o[0]".to_owned(), tot(2.0)),
        ]);
        let theirs3 = BTreeMap::from([("net7".to_owned(), tot(3.0))]);
        let m3 = super::match_port_names(&ours3, theirs3, &a);
        assert_eq!(m3["net7"].c, 3.0);
        assert!(!m3.contains_key("outputs_o[0]"));
    }

    /// The count comes from the `TIM0424` note, the last number before "with a network".
    #[test]
    fn the_unusable_count_is_read_from_the_parasitics_note() {
        let line = "note[TIM0424]: 15887 nets are timed with stored parasitics; estimated: 134 not extracted, 7 with a network that is not usable";
        assert_eq!(super::unusable_nets(line), Some(7));
        assert_eq!(super::unusable_nets("nothing here"), None);
        assert_eq!(
            super::unusable_nets(
                "nets are timed with stored parasitics; estimated: 1 not extracted, x with a network that is not usable"
            ),
            None
        );
    }
}
