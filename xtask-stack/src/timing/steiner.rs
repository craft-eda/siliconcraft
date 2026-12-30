//! `cargo xtask bench steiner-pd [--design NAME]`: the trade-off behind `timing.pd_degree` and
//! `timing.pd_alpha` on a placed design.
//!
//! The nets are those of the Steiner wire model of the timer (`Timer::net_parasitics`, nets of
//! the ideal clock network excluded), taken at their placed pin positions with the driver
//! first. The reference tree of every net is the FLUTE tree (`pd_degree` above every degree).
//! A setting is a pair (`pd_degree`, `pd_alpha`); its trees are the reference tree for the nets
//! of at most `pd_degree` pins and a Prim-Dijkstra tree for the others. Per setting it prints:
//!
//! - the nets that change, the wirelength over the reference (sum over all nets), and the
//!   relative error of the Elmore delay of the sinks against the reference tree (mean and 99th
//!   percentile of the absolute value over the sinks of all nets, the mean signed value, and the
//!   mean over the nets that change of the worst sink delay over its reference);
//! - the time to build the trees of all nets, the best of `--repeat` runs on one thread, and
//!   the load average.
//!
//! The Elmore delay is that of the RC tree of the timer (`RcTree`) with the unit RC of the
//! timer, a pin capacitance of [`SINK_CAP_FF`] at every sink and none at the driver.
//! Everything but the time is deterministic. Designs: `ibex.minimal` (placed in process, see
//! `design.rs`) and the generated `synth-<n>k`. Not part of CI.

use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Context, Result, bail};
use sc_core::geom::Point;
use sc_kernel::Job;
use sc_steiner::{Lut, SteinerKnobs, Tree, steiner, steiner_counted};
use sc_timing::wire::elmore::{RcTree, elmore};
use sc_timing::wire::unit_rc::UnitRc;
use sc_timing::{TimingKnobs, WireKnobs};

use super::bench::knobs;
use super::design::{ibex, sky130, synthetic};
use super::stats::quantile;

/// The pin capacitance at every sink in fF (the order of a sky130 `hd` input pin).
pub const SINK_CAP_FF: f64 = 2.0;

/// The `pd_degree` values of the sweep.
const DEGREES: [usize; 15] = [2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 30, 50, 100, usize::MAX];

/// The `pd_alpha` values of the sweep.
const ALPHAS: [f64; 11] = [0.0, 0.1, 0.2, 0.3, 0.4, 0.45, 0.5, 0.6, 0.7, 0.85, 1.0];

/// The degree classes of the per-degree table.
const CLASSES: [(usize, usize); 7] = [
    (4, 7),
    (8, 11),
    (12, 15),
    (16, 31),
    (32, 63),
    (64, 255),
    (256, usize::MAX),
];

/// A net as placed: the pins with the driver first, and a unique ID per pin.
pub type Pins = Vec<(Point, u32)>;

/// The placed nets of a design, the unit RC and the database units per micron.
pub struct Placed {
    pub nets: Vec<Pins>,
    pub unit: UnitRc,
    pub dbu_per_um: f64,
}

/// The nets of the wire model of the timer built on `db` at the default knobs.
///
/// # Errors
/// A timer that does not build or update, or a design without a wire model.
pub fn placed(db: &sc_db::Db) -> Result<Placed> {
    let job = Job::new(None);
    let k: TimingKnobs = knobs(&[])?;
    let (mut t, _para) = super::bench::timer_of(db, &k, &WireKnobs::default(), &job)
        .map_err(|d| anyhow::anyhow!("{}", d.message))?;
    t.update_full(&job)
        .map_err(|d| anyhow::anyhow!("{}", d.message))?;
    let p = t
        .net_parasitics(&sc_db::DesignPlacement::of(db.id(), &db.snapshot()))
        .map_err(|d| anyhow::anyhow!("{}", d.message))?
        .context("the timer has no wire model")?;
    let nets = p
        .nets
        .iter()
        .map(|n| {
            n.pins
                .iter()
                .enumerate()
                .map(|(i, v)| (n.tree.nodes[i], v.0))
                .collect()
        })
        .collect();
    Ok(Placed {
        nets,
        unit: p.unit,
        dbu_per_um: p.dbu_per_um,
    })
}

/// The Elmore delays in ps of the sinks of `tree` (pins 1.. in input order).
fn sink_delays(tree: &Tree, n: usize, unit: &UnitRc, dbu_per_um: f64) -> Vec<f64> {
    let mut caps = vec![SINK_CAP_FF; n];
    caps[0] = 0.0;
    let rc = RcTree::build(tree, unit, dbu_per_um, &caps);
    let d = elmore(&rc);
    (1..n).map(|i| d[rc.node[i] as usize]).collect()
}

/// What a setting does to the nets, against the reference trees.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Quality {
    /// The nets whose tree is a Prim-Dijkstra tree.
    pub changed: usize,
    /// The wirelength of all trees over that of the reference trees.
    pub wl_ratio: f64,
    /// Mean of the absolute relative Elmore error over the sinks of all nets.
    pub mean_abs: f64,
    /// 99th percentile of the same.
    pub p99_abs: f64,
    /// Mean of the signed relative error.
    pub mean_signed: f64,
    /// Mean over the changed nets of the largest sink delay over that of the reference.
    pub worst_sink: f64,
}

/// Reference trees of the nets and their sink delays.
pub struct Reference {
    pub trees: Vec<Tree>,
    pub delays: Vec<Vec<f64>>,
}

/// The knobs of a setting.
fn setting(degree: usize, alpha: f64) -> SteinerKnobs {
    SteinerKnobs {
        pd_degree: degree,
        pd_alpha: alpha,
        ..sc_timing::wire::steiner_knobs(&TimingKnobs::default())
    }
}

/// The FLUTE tree of every net.
#[must_use]
pub fn reference(p: &Placed, lut: &Lut) -> Reference {
    let k = setting(usize::MAX, 0.45);
    let trees: Vec<Tree> = p.nets.iter().map(|n| steiner(n, &k, lut)).collect();
    let delays = trees
        .iter()
        .zip(&p.nets)
        .map(|(t, n)| sink_delays(t, n.len(), &p.unit, p.dbu_per_um))
        .collect();
    Reference { trees, delays }
}

/// The quality of the setting `(degree, alpha)`.
#[must_use]
#[allow(
    clippy::cast_precision_loss,
    clippy::many_single_char_names,
    reason = "counts become f64; p, r, k, n, t, d, e are the net set, reference, knobs, pins, tree, delays, error"
)]
pub fn quality(p: &Placed, r: &Reference, lut: &Lut, degree: usize, alpha: f64) -> Quality {
    let k = setting(degree, alpha);
    let (mut wl, mut wl_ref) = (0_i64, 0_i64);
    let mut errs: Vec<f64> = Vec::new();
    let (mut signed, mut sinks) = (0.0, 0_usize);
    let (mut worst, mut changed) = (0.0, 0_usize);
    for (i, net) in p.nets.iter().enumerate() {
        let n = net.len();
        wl_ref += r.trees[i].length();
        sinks += n - 1;
        if n <= k.pd_degree {
            wl += r.trees[i].length();
            errs.extend(std::iter::repeat_n(0.0, n - 1));
            continue;
        }
        changed += 1;
        let t = steiner(net, &k, lut);
        wl += t.length();
        let d = sink_delays(&t, n, &p.unit, p.dbu_per_um);
        let mut max_new = 0.0_f64;
        let mut max_ref = 0.0_f64;
        for (a, b) in d.iter().zip(&r.delays[i]) {
            let e = if *b > 0.0 { a / b - 1.0 } else { 0.0 };
            errs.push(e.abs());
            signed += e;
            max_new = max_new.max(*a);
            max_ref = max_ref.max(*b);
        }
        worst += if max_ref > 0.0 {
            max_new / max_ref
        } else {
            1.0
        };
    }
    Quality {
        changed,
        wl_ratio: wl as f64 / wl_ref.max(1) as f64,
        mean_abs: errs.iter().sum::<f64>() / sinks.max(1) as f64,
        p99_abs: quantile(&errs, 0.99).unwrap_or(0.0),
        mean_signed: signed / sinks.max(1) as f64,
        worst_sink: if changed == 0 {
            1.0
        } else {
            worst / changed as f64
        },
    }
}

/// The time in ms to build the trees of all nets with the setting, the best of `repeat` runs.
#[allow(
    clippy::disallowed_methods,
    reason = "a printed measurement, not a result"
)]
fn build_ms(p: &Placed, lut: &Lut, k: &SteinerKnobs, repeat: usize) -> f64 {
    let mut best = f64::INFINITY;
    for _ in 0..repeat {
        let t0 = std::time::Instant::now();
        let mut sink = 0_usize;
        for n in &p.nets {
            sink += steiner(n, k, lut).nodes.len();
        }
        std::hint::black_box(sink);
        best = best.min(t0.elapsed().as_secs_f64() * 1e3);
    }
    best
}

/// The work units (`steiner_counted`) of the trees of all nets with the setting. They depend on
/// the pins only, so they do not move with the load of the machine.
fn work(p: &Placed, lut: &Lut, k: &SteinerKnobs) -> u64 {
    p.nets.iter().map(|n| steiner_counted(n, k, lut).1).sum()
}

fn load_average() -> f64 {
    std::fs::read_to_string("/proc/loadavg")
        .ok()
        .and_then(|t| t.split_whitespace().next().and_then(|w| w.parse().ok()))
        .unwrap_or(f64::NAN)
}

fn degree_label(d: usize) -> String {
    if d == usize::MAX {
        "FLUTE".to_owned()
    } else {
        d.to_string()
    }
}

fn range_label(lo: usize, hi: usize) -> String {
    if hi == usize::MAX {
        format!("{lo}+")
    } else {
        format!("{lo}-{hi}")
    }
}

const HEAD: &str = "  setting                 nets_pd   WL/ref  |dly err| mean      p99   signed  worst/ref   work Mu  build ms  x FLUTE";

/// A row of a sweep: label, `pd_degree`, `pd_alpha`.
type Row = (String, usize, f64);

/// The report of one design.
///
/// # Errors
/// FLUTE tables that cannot be read.
#[allow(
    clippy::cast_precision_loss,
    clippy::too_many_lines,
    reason = "counts become f64; one table after the other"
)]
pub fn report(name: &str, p: &Placed, repeat: usize) -> Result<String> {
    let lut = Lut::load().map_err(|d| anyhow::anyhow!("{}", d.message))?;
    let r = reference(p, lut);
    let mut o = String::new();
    let load0 = load_average();
    let maxn = p.nets.iter().map(Vec::len).max().unwrap_or(0);
    writeln!(
        o,
        "{name}: {} nets, {} sinks, largest net {maxn} pins, sink capacitance {SINK_CAP_FF} fF, unit RC h {:?} v {:?} (kOhm, fF per um), {} DBU per um",
        p.nets.len(),
        p.nets.iter().map(|n| n.len() - 1).sum::<usize>(),
        p.unit.h,
        p.unit.v,
        p.dbu_per_um
    )?;
    writeln!(o, "degree histogram (pins: nets)")?;
    for (lo, hi) in [
        (2, 2),
        (3, 3),
        (4, 7),
        (8, 11),
        (12, 15),
        (16, 31),
        (32, 63),
        (64, 255),
        (256, usize::MAX),
    ] {
        let c = p
            .nets
            .iter()
            .filter(|n| n.len() >= lo && n.len() <= hi)
            .count();
        writeln!(o, "  {}: {c}", range_label(lo, hi))?;
    }
    let flute_ms = build_ms(p, lut, &setting(usize::MAX, 0.45), repeat);
    let sections: [(&str, Vec<Row>); 3] = [
        (
            "sweep of pd_degree at pd_alpha 0.45",
            DEGREES
                .iter()
                .map(|&d| (format!("pd_degree {}", degree_label(d)), d, 0.45))
                .collect(),
        ),
        (
            "sweep of pd_alpha at pd_degree 11 (the default)",
            ALPHAS
                .iter()
                .map(|&a| (format!("pd_alpha {a:.2}"), 11, a))
                .collect(),
        ),
        (
            "sweep of pd_alpha with Prim-Dijkstra on every net of 3 pins and more (pd_degree 2)",
            ALPHAS
                .iter()
                .map(|&a| (format!("pd_alpha {a:.2}"), 2, a))
                .collect(),
        ),
    ];
    for (title, rows) in &sections {
        writeln!(o, "{title}")?;
        writeln!(o, "{HEAD}")?;
        for (label, d, a) in rows {
            let q = quality(p, &r, lut, *d, *a);
            let ms = build_ms(p, lut, &setting(*d, *a), repeat);
            let wu = work(p, lut, &setting(*d, *a)) as f64 / 1e6;
            writeln!(
                o,
                "  {label:<22} {:>8} {:>8.4} {:>9.4} {:>8.4} {:>8.4} {:>10.4} {:>9.3} {:>10.2} {:>8.2}",
                q.changed,
                q.wl_ratio,
                q.mean_abs,
                q.p99_abs,
                q.mean_signed,
                q.worst_sink,
                wu,
                ms,
                ms / flute_ms
            )?;
        }
    }
    writeln!(
        o,
        "per degree class, Prim-Dijkstra at pd_alpha 0.45 on the nets of the class only"
    )?;
    writeln!(
        o,
        "  class       nets   WL PD/FL  mean sink dly PD/FL  worst sink PD/FL  work/net FLUTE  work/net PD"
    )?;
    for (lo, hi) in CLASSES {
        let nets: Vec<Pins> = p
            .nets
            .iter()
            .filter(|n| n.len() >= lo && n.len() <= hi)
            .cloned()
            .collect();
        if nets.is_empty() {
            continue;
        }
        let sub = Placed {
            nets,
            unit: p.unit,
            dbu_per_um: p.dbu_per_um,
        };
        let sr = reference(&sub, lut);
        let q = quality(&sub, &sr, lut, 1, 0.45);
        let per = sub.nets.len() as f64;
        let wf = work(&sub, lut, &setting(usize::MAX, 0.45)) as f64 / per;
        let wp = work(&sub, lut, &setting(1, 0.45)) as f64 / per;
        writeln!(
            o,
            "  {:<9} {:>6} {:>10.4} {:>20.4} {:>17.4} {:>15.0} {:>12.0}",
            range_label(lo, hi),
            sub.nets.len(),
            q.wl_ratio,
            1.0 + q.mean_signed,
            q.worst_sink,
            wf,
            wp
        )?;
    }
    writeln!(
        o,
        "  build times are the best of {repeat} runs on one thread and move with the load, by 30 percent or more within one run"
    )?;
    writeln!(
        o,
        "  load average before {load0:.2}, after {:.2}",
        load_average()
    )?;
    Ok(o)
}

/// Runs the command.
///
/// # Errors
/// A design that cannot be built, or an unknown design.
pub fn run(root: &Path, designs: &[String], repeat: usize) -> Result<()> {
    let libs = sky130()?;
    let names: Vec<String> = if designs.is_empty() {
        vec!["ibex.minimal".to_owned()]
    } else {
        designs.to_vec()
    };
    for name in &names {
        println!("{name}: building the design");
        let db = if name == "ibex.minimal" {
            ibex(root, &libs)?
        } else if let Some(n) = name
            .strip_prefix("synth-")
            .and_then(|s| s.strip_suffix('k'))
            .and_then(|s| s.parse::<usize>().ok())
        {
            synthetic(&libs, n * 1000, super::bench::SEED)?
        } else {
            bail!("unknown design `{name}` (ibex.minimal, synth-<n>k)");
        };
        let p = placed(&db)?;
        print!("{}", report(name, &p, repeat.max(1))?);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pt(x: i32, y: i32) -> Point {
        Point { x, y }
    }

    /// A net of 14 pins, scattered so that Prim-Dijkstra and FLUTE differ.
    fn net() -> Pins {
        let mut v = vec![(pt(0, 0), 0)];
        for i in 1..14_i32 {
            v.push((
                pt(1000 * i + 37 * (i % 3), 900 * ((i * 7) % 5) + 11 * i),
                u32::try_from(i).unwrap(),
            ));
        }
        v
    }

    fn unit() -> UnitRc {
        UnitRc {
            h: (0.002, 0.1),
            v: (0.004, 0.3),
            via: sc_timing::wire::unit_rc::NO_VIA,
            sink_c: 0.0,
        }
    }

    fn design() -> Placed {
        Placed {
            nets: vec![net()],
            unit: unit(),
            dbu_per_um: 1000.0,
        }
    }

    #[test]
    fn degree_threshold_decides_which_nets_change() {
        let p = design();
        let lut = Lut::load().unwrap();
        // The reference is built here from FLUTE alone, not from `reference`.
        let flute = steiner(&p.nets[0], &setting(usize::MAX, 0.45), lut);
        let r = reference(&p, lut);
        assert_eq!(r.trees[0].length(), flute.length());
        // 14 pins: pd_degree 14 keeps FLUTE, 13 builds Prim-Dijkstra.
        let keep = quality(&p, &r, lut, 14, 0.45);
        assert_eq!(keep.changed, 0);
        assert!((keep.wl_ratio - 1.0).abs() < 1e-12);
        assert!(keep.mean_abs.abs() < 1e-12);
        let pd = quality(&p, &r, lut, 13, 0.45);
        assert_eq!(pd.changed, 1);
        assert!(pd.mean_abs > 1e-3, "{pd:?}");
        assert!((pd.wl_ratio - 1.0).abs() > 1e-4, "{pd:?}");
    }

    #[test]
    fn prim_dijkstra_differs_and_alpha_matters() {
        let p = design();
        let lut = Lut::load().unwrap();
        let r = reference(&p, lut);
        let a = quality(&p, &r, lut, 11, 0.0);
        let b = quality(&p, &r, lut, 11, 1.0);
        assert_eq!((a.changed, b.changed), (1, 1));
        // FLUTE is the shorter tree; the shortest-path tree is longer than the spanning tree
        // and its worst sink is not slower.
        assert!(a.wl_ratio >= 1.0 && b.wl_ratio > a.wl_ratio, "{a:?} {b:?}");
        assert!(b.worst_sink < a.worst_sink, "{a:?} {b:?}");
        // A net at the degree keeps its reference tree.
        assert_eq!(quality(&p, &r, lut, 14, 1.0).changed, 0);
    }

    #[test]
    fn elmore_of_a_two_pin_net_is_by_hand() {
        // 100 um horizontal: R = 0.2 kOhm, wire C = 10 fF, half at the sink with its 2 fF:
        // 0.2 * (5 + 2) = 1.4 ps.
        let lut = Lut::load().unwrap();
        let k = setting(usize::MAX, 0.45);
        let t = steiner(&[(pt(0, 0), 0), (pt(100_000, 0), 1)], &k, lut);
        let d = sink_delays(&t, 2, &unit(), 1000.0);
        assert!((d[0] - 1.4).abs() < 1e-9, "{d:?}");
    }
}
