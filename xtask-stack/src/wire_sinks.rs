//! `cargo xtask wire-sinks`: two wire networks of one placed design compared per sink.
//!
//! The estimate (`io.write_spef` on the Steiner wires) and a reference (the extraction of the
//! routed design, or an estimate of another tool) are two SPEF files with the same nets and
//! pins. A total per net hides where the resistance lies: a net can carry the right sum with
//! too little of it on the path from the driver to a sink. This command compares what the
//! timer reads at each sink: the resistance of the path from the driver to the sink, and the
//! Elmore delay of the sink, both networks loaded with the same pin capacitance per sink
//! (`--pin-ff`, since a SPEF holds no pin capacitances).
//!
//! A net is compared when both files have it with the same pins, one driver, no port, and both
//! networks are trees that reach every pin. The other nets are counted by reason. Nets are
//! matched by name with the escapes removed. The rows are classes of the sink count; each
//! ratio is the sum of the estimate over the sum of the reference, and the spread is given by
//! the 10th, 50th and 90th percentile of the ratio of the single sinks.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::Args;
use sc_spef::{SpefConn, SpefDir, SpefNet, SpefNode};

use crate::wire_rc_fit::key;

/// The options of the command.
#[derive(Args, Debug)]
pub struct Options {
    /// The SPEF of the estimate.
    #[arg(long)]
    pub estimate: PathBuf,
    /// The SPEF of the reference of the same placed design.
    #[arg(long)]
    pub reference: PathBuf,
    /// The pin capacitance in fF put on every sink of both networks for the Elmore delay.
    #[arg(long)]
    pub pin_ff: f64,
    /// The lowest sink count of each class, comma separated and increasing from 1.
    #[arg(long, value_delimiter = ',', default_value = "1,2,4,9,17,41")]
    pub classes: Vec<usize>,
    /// A net to leave out (a clock net); once per net.
    #[arg(long = "skip", value_name = "NET")]
    pub skip: Vec<String>,
    /// The file of the table to write (Markdown); the table is printed as well.
    #[arg(long)]
    pub out: Option<PathBuf>,
}

/// One network as the timer reads it at the sinks.
#[derive(Clone, Debug, PartialEq)]
pub struct Sinks {
    /// The sum of the resistors in kOhm.
    pub total_r: f64,
    /// The sum of the wire capacitors in fF.
    pub wire_c: f64,
    /// Per sink, by pin name: the resistance of the path from the driver in kOhm and the
    /// Elmore delay in ps.
    pub at: BTreeMap<String, (f64, f64)>,
    /// The resistors from a node to itself, dropped.
    pub self_res: usize,
}

/// Why a net is not compared.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Skip {
    /// A port is on the net.
    Port,
    /// Not exactly one driver, or no sink.
    Driver,
    /// A resistor closes a loop.
    Loop,
    /// A pin is not reached from the driver.
    Open,
}

/// The name of a node within its net.
fn node_name(n: &SpefNode) -> String {
    match n {
        SpefNode::Port(p) => format!("port {p}"),
        SpefNode::Pin { inst, pin } => format!("{}:{pin}", inst.replace('\\', "")),
        SpefNode::Internal(k) => format!(":{k}"),
    }
}

/// The network of `net` read from its driver, every sink loaded with `pin_ff`.
///
/// # Errors
/// [`Skip`] for a net that is not a tree from one driver to its sinks.
pub fn sinks(net: &SpefNet, pin_ff: f64) -> std::result::Result<Sinks, Skip> {
    let mut driver = None;
    let mut outputs = 0;
    let mut pins: Vec<String> = Vec::new();
    for c in &net.conns {
        match c {
            SpefConn::Port { .. } => return Err(Skip::Port),
            SpefConn::Pin { inst, pin, dir, .. } => {
                let name = format!("{}:{pin}", inst.replace('\\', ""));
                if *dir == SpefDir::Output {
                    outputs += 1;
                    driver = Some(name.clone());
                }
                pins.push(name);
            }
        }
    }
    let (Some(driver), 1) = (driver, outputs) else {
        return Err(Skip::Driver);
    };
    if pins.len() < 2 {
        return Err(Skip::Driver);
    }
    // Nodes by name, the driver first.
    let mut id: BTreeMap<String, usize> = BTreeMap::new();
    id.insert(driver.clone(), 0);
    let of = |name: String, id: &mut BTreeMap<String, usize>| {
        let fresh = id.len();
        *id.entry(name).or_insert(fresh)
    };
    let edges: Vec<(usize, usize, f64)> = net
        .res
        .iter()
        .map(|(a, b, r)| (of(node_name(a), &mut id), of(node_name(b), &mut id), *r))
        .collect();
    let caps: Vec<(usize, f64)> = net
        .caps
        .iter()
        .map(|c| (of(node_name(&c.a), &mut id), c.ff))
        .collect();
    let tree = crate::timing::extract::rooted(id.len(), &edges).map_err(|_| Skip::Loop)?;
    let (parent, r, new_of) = (&tree.parent, &tree.r, &tree.new_of);
    let mut c = vec![0.0_f64; parent.len()];
    let mut wire_c = 0.0;
    for &(node, ff) in &caps {
        wire_c += ff;
        if new_of[node] != usize::MAX {
            c[new_of[node]] += ff;
        }
    }
    let mut at = BTreeMap::new();
    let mut sink_nodes = Vec::new();
    for name in pins.iter().filter(|name| **name != driver) {
        let node = id
            .get(name)
            .map(|&k| new_of[k])
            .filter(|&k| k != usize::MAX)
            .ok_or(Skip::Open)?;
        c[node] += pin_ff;
        sink_nodes.push((name.clone(), node));
    }
    // The Elmore delay of the tree: the one rule of the workspace.
    let (_, delay) = craft_core::rc::elmore(parent, r, &c);
    for (name, node) in sink_nodes {
        let mut path = 0.0;
        let mut k = node;
        while k != 0 {
            path += r[k];
            k = parent[k] as usize;
        }
        at.insert(name, (path, delay[node]));
    }
    Ok(Sinks {
        total_r: edges.iter().filter(|e| e.0 != e.1).map(|e| e.2).sum(),
        wire_c,
        at,
        self_res: tree.self_res,
    })
}

/// The sums of one class of nets, estimate and reference.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Class {
    /// Nets and sinks.
    pub nets: usize,
    /// Sinks.
    pub sinks: usize,
    /// Wire capacitance, total resistance, path resistance over the sinks, Elmore delay over
    /// the sinks and Elmore delay of the farthest sink of each net: `[estimate, reference]`.
    pub sums: [[f64; 2]; 5],
    /// The ratio estimate over reference of the path resistance of each sink whose reference
    /// is above 0.
    pub path_ratio: Vec<f64>,
    /// The same of the Elmore delay.
    pub elmore_ratio: Vec<f64>,
}

/// The comparison of two files.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Table {
    /// The classes by their lowest sink count.
    pub classes: Vec<(usize, Class)>,
    /// The nets of the estimate that are not compared, by reason, estimate then reference.
    pub skipped: BTreeMap<(Skip, bool), usize>,
    /// The nets of the estimate that the reference lacks, or whose pins differ.
    pub unmatched: usize,
    /// The resistors from a node to itself that were dropped in the nets read: `[estimate, reference]`.
    pub self_res: [usize; 2],
}

/// Compares the nets of `estimate` with those of `reference`.
///
/// # Errors
/// Class bounds that do not start at 1 and increase, or two reference nets of one name.
pub fn compare(
    estimate: &[SpefNet],
    reference: &[SpefNet],
    pin_ff: f64,
    bounds: &[usize],
    skip: &[String],
) -> Result<Table> {
    if bounds.first() != Some(&1) || bounds.windows(2).any(|w| w[0] >= w[1]) {
        bail!("the classes must start at 1 and increase");
    }
    let mut refs: BTreeMap<String, &SpefNet> = BTreeMap::new();
    for n in reference {
        if refs.insert(key(n), n).is_some() {
            bail!(
                "two nets of the reference have the name `{}` once the escapes are removed",
                key(n)
            );
        }
    }
    let mut table = Table {
        classes: bounds.iter().map(|&b| (b, Class::default())).collect(),
        ..Table::default()
    };
    for n in estimate {
        let name = key(n);
        if skip.iter().any(|s| s.replace('\\', "") == name) {
            continue;
        }
        let Some(r) = refs.get(&name) else {
            table.unmatched += 1;
            continue;
        };
        let e = match sinks(n, pin_ff) {
            Ok(e) => {
                table.self_res[0] += e.self_res;
                e
            }
            Err(why) => {
                *table.skipped.entry((why, false)).or_default() += 1;
                continue;
            }
        };
        let r = match sinks(r, pin_ff) {
            Ok(r) => {
                table.self_res[1] += r.self_res;
                r
            }
            Err(why) => {
                *table.skipped.entry((why, true)).or_default() += 1;
                continue;
            }
        };
        if !e.at.keys().eq(r.at.keys()) {
            table.unmatched += 1;
            continue;
        }
        let count = e.at.len();
        let slot = bounds.partition_point(|&b| b <= count) - 1;
        let class = &mut table.classes[slot].1;
        class.nets += 1;
        class.sinks += count;
        class.sums[0][0] += e.wire_c;
        class.sums[0][1] += r.wire_c;
        class.sums[1][0] += e.total_r;
        class.sums[1][1] += r.total_r;
        let (mut far_e, mut far_r) = (0.0_f64, 0.0_f64);
        for ((pe, de), (pr, dr)) in e.at.values().zip(r.at.values()) {
            class.sums[2][0] += pe;
            class.sums[2][1] += pr;
            class.sums[3][0] += de;
            class.sums[3][1] += dr;
            far_e = far_e.max(*de);
            far_r = far_r.max(*dr);
            if *pr > 0.0 {
                class.path_ratio.push(pe / pr);
            }
            if *dr > 0.0 {
                class.elmore_ratio.push(de / dr);
            }
        }
        class.sums[4][0] += far_e;
        class.sums[4][1] += far_r;
    }
    Ok(table)
}

/// The value at the share `q` of the sorted values `v`, `NaN` for none.
fn quantile(v: &[f64], q: f64) -> f64 {
    if v.is_empty() {
        return f64::NAN;
    }
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "an index into a slice"
    )]
    let i = ((v.len() - 1) as f64 * q).round() as usize;
    v[i]
}

/// The table as Markdown: one row per class and one of all nets.
#[must_use]
pub fn render(t: &Table) -> String {
    let mut s = String::from(
        "| sinks | nets | sinks | wire C | total R | path R | Elmore | Elmore, farthest sink | path R per sink: p10, p50, p90 | Elmore per sink: p10, p50, p90 |\n|---|---|---|---|---|---|---|---|---|---|\n",
    );
    let mut all = Class::default();
    let mut rows: Vec<(String, Class)> = Vec::new();
    for (i, (lo, c)) in t.classes.iter().enumerate() {
        let name = match t.classes.get(i + 1) {
            Some((next, _)) if *next == lo + 1 => lo.to_string(),
            Some((next, _)) => format!("{lo} to {}", next - 1),
            None => format!("{lo} and more"),
        };
        all.nets += c.nets;
        all.sinks += c.sinks;
        for (a, b) in all.sums.iter_mut().zip(&c.sums) {
            a[0] += b[0];
            a[1] += b[1];
        }
        all.path_ratio.extend_from_slice(&c.path_ratio);
        all.elmore_ratio.extend_from_slice(&c.elmore_ratio);
        rows.push((name, c.clone()));
    }
    rows.push(("all".to_owned(), all));
    for (name, mut c) in rows {
        c.path_ratio.sort_by(f64::total_cmp);
        c.elmore_ratio.sort_by(f64::total_cmp);
        if c.nets == 0 {
            let _ = writeln!(s, "| {name} | 0 | 0 | - | - | - | - | - | - | - |");
            continue;
        }
        let ratio = |k: usize| c.sums[k][0] / c.sums[k][1];
        let spread = |v: &[f64]| {
            format!(
                "{:.2}, {:.2}, {:.2}",
                quantile(v, 0.1),
                quantile(v, 0.5),
                quantile(v, 0.9)
            )
        };
        let _ = writeln!(
            s,
            "| {name} | {} | {} | {:.3} | {:.3} | {:.3} | {:.3} | {:.3} | {} | {} |",
            c.nets,
            c.sinks,
            ratio(0),
            ratio(1),
            ratio(2),
            ratio(3),
            ratio(4),
            spread(&c.path_ratio),
            spread(&c.elmore_ratio)
        );
    }
    let _ = writeln!(s, "\nnot in the reference or other pins: {}", t.unmatched);
    for ((why, in_reference), count) in &t.skipped {
        let _ = writeln!(
            s,
            "not compared, {why:?} in the {}: {count}",
            if *in_reference {
                "reference"
            } else {
                "estimate"
            }
        );
    }
    if t.self_res != [0, 0] {
        let _ = writeln!(
            s,
            "note: resistors from a node to itself dropped (no current): {} in the estimate, {} in the reference",
            t.self_res[0], t.self_res[1]
        );
    }
    s
}

/// The nets of the SPEF file `p`.
fn read(p: &Path) -> Result<Vec<SpefNet>> {
    let data = std::fs::read(p).with_context(|| format!("read {}", p.display()))?;
    let (parsed, _) = sc_spef::read(&data, &p.display().to_string()).map_err(|e| {
        anyhow::anyhow!(
            "{}: {}",
            p.display(),
            e.iter()
                .map(|d| d.message.clone())
                .collect::<Vec<_>>()
                .join("; ")
        )
    })?;
    Ok(parsed.nets)
}

/// Runs the command.
///
/// # Errors
/// An unreadable file or a bad option.
pub fn run(opt: &Options) -> Result<()> {
    if opt.pin_ff.is_nan() || opt.pin_ff < 0.0 {
        bail!("--pin-ff must be at least 0");
    }
    let t = compare(
        &read(&opt.estimate)?,
        &read(&opt.reference)?,
        opt.pin_ff,
        &opt.classes,
        &opt.skip,
    )?;
    let text = render(&t);
    print!("{text}");
    if let Some(out) = &opt.out {
        std::fs::write(out, &text).with_context(|| format!("write {}", out.display()))?;
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::float_cmp, reason = "hand values in numeric tests")]
mod tests {
    use super::*;

    const HEAD: &str = "*SPEF \"IEEE 1481-1998\"\n*DESIGN \"top\"\n*DATE \"x\"\n*VENDOR \"x\"\n*PROGRAM \"x\"\n*VERSION \"1\"\n*DESIGN_FLOW \"NAME_SCOPE LOCAL\"\n*DIVIDER /\n*DELIMITER :\n*BUS_DELIMITER [ ]\n*T_UNIT 1 NS\n*C_UNIT 1 FF\n*R_UNIT 1 KOHM\n*L_UNIT 1 HENRY\n\n";

    fn parse(body: &str) -> Vec<SpefNet> {
        sc_spef::read(format!("{HEAD}{body}").as_bytes(), "t.spef")
            .unwrap()
            .0
            .nets
    }

    /// A trunk `u0:X - n:1 - n:2` with the sink `a` at `n:1` and `b` at `n:2`: 1 fF at each
    /// internal node, the resistors `trunk` each and `stub` from the trunk to each pin.
    fn trunk(trunk: f64, stub: f64) -> String {
        format!(
            "*D_NET n 2\n*CONN\n*I u0:X O\n*I a:A I\n*I b:A I\n*CAP\n1 n:1 1\n2 n:2 1\n*RES\n\
             1 u0:X n:1 {trunk}\n2 n:1 n:2 {trunk}\n3 n:1 a:A {stub}\n4 n:2 b:A {stub}\n*END\n\n"
        )
    }

    #[test]
    fn the_path_and_the_elmore_delay_of_each_sink_are_read_from_the_driver() {
        let s = sinks(&parse(&trunk(2.0, 1.0))[0], 3.0).unwrap();
        assert_eq!((s.total_r, s.wire_c), (6.0, 2.0));
        // a: 2 + 1 on the path. Elmore: 2 * (1 + 1 + 3 + 3) + 1 * 3.
        assert_eq!(s.at["a:A"], (3.0, 16.0 + 3.0));
        // b: 2 + 2 + 1. Elmore: 2 * 8 + 2 * (1 + 3) + 1 * 3.
        assert_eq!(s.at["b:A"], (5.0, 16.0 + 8.0 + 3.0));
    }

    #[test]
    fn two_networks_of_one_total_differ_in_the_path_of_a_sink() {
        // The reference has its resistance on the trunk, the estimate in the stubs: the totals
        // are equal, the path to the far sink is not.
        let est = parse(&trunk(1.0, 2.0));
        let refr = parse(&trunk(2.0, 1.0));
        let t = compare(&est, &refr, 3.0, &[1, 2, 4], &[]).unwrap();
        let c = &t.classes[1].1;
        assert_eq!((c.nets, c.sinks), (1, 2));
        assert_eq!(c.sums[1], [6.0, 6.0]);
        // Paths: 3 + 4 against 3 + 5.
        assert_eq!(c.sums[2], [7.0, 8.0]);
        // Elmore: (8 + 6) + (8 + 4 + 6) against 19 + 27; the farthest sink 18 against 27.
        assert_eq!(c.sums[3], [32.0, 46.0]);
        assert_eq!(c.sums[4], [18.0, 27.0]);
        assert_eq!(c.path_ratio, [1.0, 0.8]);
        let text = render(&t);
        assert!(
            text.contains("| 2 to 3 | 1 | 2 | 1.000 | 1.000 | 0.875 | 0.696 | 0.667 |"),
            "{text}"
        );
        assert!(text.contains("| all | 1 | 2 |"), "{text}");
    }

    #[test]
    fn a_self_resistor_is_dropped_and_a_tiny_stub_is_kept() {
        let text = trunk(2.0, 1.0).replace("*END", "5 n:1 n:1 7\n6 n:2 n:3 0.000001\n*END");
        let s = sinks(&parse(&text)[0], 3.0).unwrap();
        assert_eq!(s.self_res, 1);
        // The self resistor is not in the total; the stub is.
        assert!((s.total_r - 6.000_001).abs() < 1e-12, "{}", s.total_r);
        assert_eq!(s.at["a:A"], (3.0, 19.0));
        let t = compare(&parse(&text), &parse(&text), 3.0, &[1], &[]).unwrap();
        assert_eq!(t.self_res, [1, 1]);
        assert!(
            render(&t).contains("dropped (no current): 1 in the estimate, 1 in the reference"),
            "{}",
            render(&t)
        );
        // A cycle through distinct nodes is still refused, also next to a self resistor.
        let cyc = text.replace("*END", "7 n:2 u0:X 1\n*END");
        assert_eq!(sinks(&parse(&cyc)[0], 3.0), Err(Skip::Loop));
    }

    #[test]
    fn a_net_that_is_no_tree_from_one_driver_is_counted_by_its_reason() {
        let port = parse("*D_NET p 1\n*CONN\n*P p I\n*I s:A I\n*CAP\n1 p:1 1\n*END\n\n");
        assert_eq!(sinks(&port[0], 1.0), Err(Skip::Port));
        let looped = parse(&trunk(2.0, 1.0).replace("*END", "5 a:A b:A 1\n*END"));
        assert_eq!(sinks(&looped[0], 1.0), Err(Skip::Loop));
        // A capacitor on a node that no resistor reaches does not hide the loop.
        let hidden = parse(
            &trunk(2.0, 1.0)
                .replace("*RES", "3 n:9 1\n*RES")
                .replace("*END", "5 a:A b:A 1\n*END"),
        );
        assert_eq!(sinks(&hidden[0], 1.0), Err(Skip::Loop));
        let open = parse(&trunk(2.0, 1.0).replace("4 n:2 b:A 1\n", ""));
        assert_eq!(sinks(&open[0], 1.0), Err(Skip::Open));
        let two = parse(&trunk(2.0, 1.0).replace("*I a:A I", "*I a:A O"));
        assert_eq!(sinks(&two[0], 1.0), Err(Skip::Driver));
        // The table counts them and the nets the reference lacks.
        let good = parse(&trunk(2.0, 1.0));
        let t = compare(&good, &looped, 1.0, &[1], &[]).unwrap();
        assert_eq!(t.skipped[&(Skip::Loop, true)], 1);
        assert_eq!(compare(&good, &port, 1.0, &[1], &[]).unwrap().unmatched, 1);
        assert!(compare(&good, &good, 1.0, &[2], &[]).is_err());
        let skipped = compare(&good, &good, 1.0, &[1], &["n".to_owned()]).unwrap();
        assert_eq!(skipped.classes[0].1.nets, 0);
    }
}
