//! The measurement behind `timing.pd_degree` and `timing.pd_alpha` (see `docs/site/src/content/docs/design/timing/steiner-trees.mdx`).
//!
//! `measure_pd_tradeoff` reads the ISPD 2005 benchmarks (`SC_ISPD2005`, set by `nix develop
//! .#bench`), places them with a stand-in placer (below), builds a FLUTE tree and Prim-Dijkstra
//! trees of every net and prints, per degree bucket, work units and wirelength and path length
//! against FLUTE, then the sweep of `alpha`. Run it with
//!
//! `nix develop .#bench -c cargo nextest run -p sc-timing --run-ignored only measure_pd_tradeoff --no-capture`
//!
//! The benchmarks ship no placement of the movable cells and no placer is on this branch, so
//! the stand-in is: movable cells start at random positions of the core; 20 sweeps move each
//! cell to the mean of the centres of its nets (nets of up to 100 pins, fixed cells stay);
//! then x and y are each spread to a uniform distribution by rank. Nets keep their locality
//! and the design fills the core. The measurement on a placed pinned design is
//! `cargo xtask bench steiner-pd`.

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::collapsible_if,
    clippy::many_single_char_names,
    clippy::needless_range_loop,
    clippy::too_many_lines
)]

use std::collections::HashMap;
use std::path::Path;

use sc_core::geom::Point;
use sc_io::bookshelf::model::{Fixed, PinDir};
use sc_io::bookshelf::{Files, read};

use super::{SteinerKnobs, Tree, steiner_counted};
use crate::TimingKnobs;

/// The benchmarks that the measurement reads.
const DESIGNS: [&str; 8] = [
    "adaptec1", "adaptec2", "adaptec3", "adaptec4", "bigblue1", "bigblue2", "bigblue3", "bigblue4",
];

/// A net: pin positions with the driver first.
struct Net {
    pins: Vec<(Point, u32)>,
}

fn next(s: &mut u64) -> u64 {
    *s = s.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = *s;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

struct Cells {
    w: Vec<f64>,
    h: Vec<f64>,
    x: Vec<f64>,
    y: Vec<f64>,
    fixed: Vec<bool>,
}

/// A pin of a net: cell, offset from the cell centre, and whether it is the driver.
type NetPins = Vec<(usize, f64, f64, bool)>;

/// Reads a benchmark with the Bookshelf reader of `sc-io`: the cells, the nets and the core
/// (the bounding box of the rows).
fn read_design(dir: &Path, name: &str) -> (Cells, Vec<NetPins>, (f64, f64, f64, f64)) {
    let file = |ext: &str| {
        let f = format!("{name}.{ext}");
        let bytes = std::fs::read(dir.join(&f)).expect("benchmark file");
        (bytes, f)
    };
    let (nodes, nets, pl, scl) = (file("nodes"), file("nets"), file("pl"), file("scl"));
    let files = Files {
        nodes: (&nodes.0, &nodes.1),
        nets: (&nets.0, &nets.1),
        pl: (&pl.0, &pl.1),
        scl: (&scl.0, &scl.1),
        wts: None,
    };
    let (b, _) = read(files).expect("the benchmark reads");
    let index: HashMap<&str, usize> = b
        .nodes
        .iter()
        .enumerate()
        .map(|(i, n)| (n.name.value.as_str(), i))
        .collect();
    let mut c = Cells {
        w: b.nodes.iter().map(|n| n.size.0).collect(),
        h: b.nodes.iter().map(|n| n.size.1).collect(),
        x: vec![0.0; b.nodes.len()],
        y: vec![0.0; b.nodes.len()],
        fixed: vec![false; b.nodes.len()],
    };
    for p in &b.places {
        if let Some(&i) = index.get(p.node.value.as_str()) {
            c.x[i] = p.at.0;
            c.y[i] = p.at.1;
            c.fixed[i] = p.fixed != Fixed::No;
        }
    }
    let nets = b
        .nets
        .iter()
        .map(|n| {
            n.pins
                .iter()
                .filter_map(|p| {
                    let o = p.offset.unwrap_or((0.0, 0.0));
                    index
                        .get(p.node.value.as_str())
                        .map(|&i| (i, o.0, o.1, p.dir == PinDir::Out))
                })
                .collect()
        })
        .collect();
    let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for r in &b.rows {
        x0 = x0.min(r.x);
        x1 = x1.max(r.x + f64::from(r.sites) * r.site_spacing);
        y0 = y0.min(r.y);
        y1 = y1.max(r.y + r.height);
    }
    (c, nets, (x0, y0, x1, y1))
}

/// The stand-in placement (see the module documentation).
fn place(cells: &mut Cells, nets: &[NetPins], core: (f64, f64, f64, f64)) {
    let (x0, y0, x1, y1) = core;
    let mut s = 12345_u64;
    for i in 0..cells.w.len() {
        if !cells.fixed[i] {
            cells.x[i] = x0 + (next(&mut s) % 1_000_000) as f64 / 1e6 * (x1 - x0);
            cells.y[i] = y0 + (next(&mut s) % 1_000_000) as f64 / 1e6 * (y1 - y0);
        }
    }
    let n = cells.w.len();
    for _ in 0..20 {
        let centre: Vec<(f64, f64)> = nets
            .iter()
            .map(|net| {
                let k = net.len() as f64;
                let sx: f64 = net
                    .iter()
                    .map(|p| cells.x[p.0] + cells.w[p.0] / 2.0 + p.1)
                    .sum();
                let sy: f64 = net
                    .iter()
                    .map(|p| cells.y[p.0] + cells.h[p.0] / 2.0 + p.2)
                    .sum();
                (sx / k, sy / k)
            })
            .collect();
        let mut acc = vec![(0.0_f64, 0.0_f64, 0.0_f64); n];
        for (net, c) in nets.iter().zip(&centre) {
            if net.len() < 2 || net.len() > 100 {
                continue;
            }
            for p in net {
                let a = &mut acc[p.0];
                a.0 += c.0 - p.1 - cells.w[p.0] / 2.0;
                a.1 += c.1 - p.2 - cells.h[p.0] / 2.0;
                a.2 += 1.0;
            }
        }
        for i in 0..n {
            if !cells.fixed[i] && acc[i].2 > 0.0 {
                cells.x[i] = acc[i].0 / acc[i].2;
                cells.y[i] = acc[i].1 / acc[i].2;
            }
        }
    }
    // Spread each axis to a uniform distribution by rank.
    let movable: Vec<usize> = (0..n).filter(|&i| !cells.fixed[i]).collect();
    let m = movable.len() as f64;
    for axis in 0..2 {
        let mut order = movable.clone();
        let key = |i: usize| if axis == 0 { cells.x[i] } else { cells.y[i] };
        order.sort_by(|&a, &b| key(a).total_cmp(&key(b)).then(a.cmp(&b)));
        let (lo, hi) = if axis == 0 { (x0, x1) } else { (y0, y1) };
        for (r, &i) in order.iter().enumerate() {
            let v = lo + (r as f64 + 0.5) / m * (hi - lo);
            if axis == 0 {
                cells.x[i] = v;
            } else {
                cells.y[i] = v;
            }
        }
    }
}

fn to_nets(cells: &Cells, raw: &[NetPins]) -> Vec<Net> {
    raw.iter()
        .filter(|n| n.len() >= 2)
        .map(|n| {
            let mut pins: Vec<(Point, u32)> = n
                .iter()
                .enumerate()
                .map(|(i, p)| {
                    let x = cells.x[p.0] + cells.w[p.0] / 2.0 + p.1;
                    let y = cells.y[p.0] + cells.h[p.0] / 2.0 + p.2;
                    (
                        Point {
                            x: x.round() as i32,
                            y: y.round() as i32,
                        },
                        u32::try_from(i).unwrap(),
                    )
                })
                .collect();
            // The driver first: the first output pin, else the first pin.
            let d = n.iter().position(|p| p.3).unwrap_or(0);
            pins.swap(0, d);
            Net { pins }
        })
        .collect()
}

/// Sum over sinks of the path length in the tree, and of the Manhattan distance to the driver.
fn path_stats(t: &Tree, n: usize) -> (f64, f64) {
    let mut len = vec![0_i64; t.nodes.len()];
    for &(p, c) in &t.edges {
        let (a, b) = (t.nodes[p as usize], t.nodes[c as usize]);
        len[c as usize] = len[p as usize]
            + (i64::from(a.x) - i64::from(b.x)).abs()
            + (i64::from(a.y) - i64::from(b.y)).abs();
    }
    let d = t.nodes[0];
    let mut pl = 0.0;
    let mut md = 0.0;
    for i in 1..n {
        pl += len[i] as f64;
        md += ((i64::from(t.nodes[i].x) - i64::from(d.x)).abs()
            + (i64::from(t.nodes[i].y) - i64::from(d.y)).abs()) as f64;
    }
    (pl, md)
}

const BUCKETS: [(usize, usize); 14] = [
    (4, 5),
    (6, 7),
    (8, 9),
    (10, 11),
    (12, 13),
    (14, 15),
    (16, 17),
    (18, 19),
    (20, 23),
    (24, 31),
    (32, 63),
    (64, 127),
    (128, 255),
    (256, usize::MAX),
];

const ALPHAS: [f64; 21] = [
    0.0, 0.05, 0.1, 0.15, 0.2, 0.25, 0.3, 0.35, 0.4, 0.45, 0.5, 0.55, 0.6, 0.65, 0.7, 0.75, 0.8,
    0.85, 0.9, 0.95, 1.0,
];

#[derive(Default, Clone, Copy)]
struct Acc {
    nets: f64,
    work_f: f64,
    work_p: f64,
    wl_ratio: f64,
    pl_f: f64,
    pl_p: f64,
    dominated: f64,
}

#[test]
#[ignore = "measurement; needs SC_ISPD2005 (nix develop .#bench)"]
fn measure_pd_tradeoff() {
    let root = std::env::var("SC_ISPD2005").expect("SC_ISPD2005 (nix develop .#bench)");
    let lut = super::Lut::load().unwrap();
    let base = SteinerKnobs::from_knobs(&TimingKnobs::default());
    let flute = SteinerKnobs {
        pd_degree: usize::MAX,
        ..base
    };
    let default_alpha = base.pd_alpha;
    let mut by_bucket = vec![Acc::default(); BUCKETS.len()];
    // Sweep accumulators over three groups: the nets that get PD below degree 64, those of
    // degree 64 and more, and all of them.
    let first_pd = base.pd_degree + 1;
    let groups: [(usize, usize); 3] = [(first_pd, 63), (64, usize::MAX), (first_pd, usize::MAX)];
    let mut sweep = vec![vec![(0.0_f64, 0.0_f64, 0.0_f64); ALPHAS.len()]; groups.len()];
    for name in DESIGNS {
        let dir = Path::new(&root).join(name);
        let (mut cells, raw, core) = read_design(&dir, name);
        place(&mut cells, &raw, core);
        let nets = to_nets(&cells, &raw);
        eprintln!("{name}: {} nets", nets.len());
        for (k, net) in nets.iter().enumerate() {
            let n = net.pins.len();
            // Every fourth net below degree 10 is enough for the table.
            if n < 4 || n < 10 && k % 4 != 0 {
                continue;
            }
            let (tf, wf) = steiner_counted(&net.pins, &flute, lut);
            let wl_f = tf.length() as f64;
            let (pl_f, md) = path_stats(&tf, n);
            if let Some(b) = BUCKETS.iter().position(|&(lo, hi)| n >= lo && n <= hi) {
                let kp = SteinerKnobs {
                    pd_degree: 1,
                    pd_alpha: default_alpha,
                    ..base
                };
                let (tp, wp) = steiner_counted(&net.pins, &kp, lut);
                let (pl_p, _) = path_stats(&tp, n);
                let a = &mut by_bucket[b];
                a.nets += 1.0;
                a.work_f += wf as f64;
                a.work_p += wp as f64;
                a.wl_ratio += tp.length() as f64 / wl_f;
                a.pl_f += pl_f / md.max(1.0);
                a.pl_p += pl_p / md.max(1.0);
                if wl_f <= tp.length() as f64 && pl_f <= pl_p {
                    a.dominated += 1.0;
                }
            }
            for (g, &(lo, hi)) in groups.iter().enumerate() {
                if n < lo || n > hi {
                    continue;
                }
                for (ai, &alpha) in ALPHAS.iter().enumerate() {
                    let kp = SteinerKnobs {
                        pd_degree: 1,
                        pd_alpha: alpha,
                        ..base
                    };
                    let (tp, _) = steiner_counted(&net.pins, &kp, lut);
                    let (pl_p, _) = path_stats(&tp, n);
                    let s = &mut sweep[g][ai];
                    s.0 += tp.length() as f64 / wl_f;
                    s.1 += pl_p / md.max(1.0);
                    s.2 += 1.0;
                }
            }
        }
    }
    println!(
        "alpha {default_alpha}; PL is the sum of source-sink path lengths over the sum of Manhattan distances"
    );
    println!(
        "cost FL is PL(FLUTE)-1 (its WL is the reference); cost PD is (WL PD/FL - 1) + (PL PD - 1)"
    );
    println!(
        "{:>10} {:>7} {:>10} {:>10} {:>9} {:>8} {:>8} {:>10} {:>9} {:>9}",
        "degree",
        "nets",
        "work FLUTE",
        "work PD",
        "WL PD/FL",
        "PL FLUTE",
        "PL PD",
        "FLUTE dom%",
        "cost FL",
        "cost PD"
    );
    for (b, a) in by_bucket.iter().enumerate() {
        let (lo, hi) = BUCKETS[b];
        let hi = if hi == usize::MAX {
            "+".to_owned()
        } else {
            format!("-{hi}")
        };
        println!(
            "{:>10} {:>7} {:>10.0} {:>10.0} {:>9.4} {:>8.4} {:>8.4} {:>10.2} {:>9.4} {:>9.4}",
            format!("{lo}{hi}"),
            a.nets,
            a.work_f / a.nets,
            a.work_p / a.nets,
            a.wl_ratio / a.nets,
            a.pl_f / a.nets,
            a.pl_p / a.nets,
            100.0 * a.dominated / a.nets,
            a.pl_f / a.nets - 1.0,
            a.wl_ratio / a.nets - 1.0 + a.pl_p / a.nets - 1.0
        );
    }
    for (g, &(lo, hi)) in groups.iter().enumerate() {
        let hi = if hi == usize::MAX {
            "+".to_owned()
        } else {
            format!("-{hi}")
        };
        println!("sweep of alpha, nets of degree {lo}{hi}: WL against FLUTE, PL, excess sum");
        for (ai, &alpha) in ALPHAS.iter().enumerate() {
            let s = sweep[g][ai];
            let (w, p) = (s.0 / s.2, s.1 / s.2);
            println!(
                "  alpha {alpha:.2}  WL {w:.4}  PL {p:.4}  (WL-1)+(PL-1) {:.4}  nets {}",
                w - 1.0 + p - 1.0,
                s.2
            );
        }
    }
}
