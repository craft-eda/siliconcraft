//! The measurements behind `timing.pd_degree`, `timing.pd_alpha` and the spanning graph of
//! Prim-Dijkstra (see `docs/site/src/content/docs/design/timing/steiner-trees.mdx`).
//!
//! `measure_pd_tradeoff` reads the ISPD 2005 benchmarks (`SC_ISPD2005`, set by `nix develop
//! .#bench`), places them with a stand-in placer (below), builds a FLUTE tree and Prim-Dijkstra
//! trees of every net and prints, per degree bucket, work units and wirelength and path length
//! against FLUTE, then the sweep of `alpha`. Run it with
//!
//! `nix develop .#bench -c cargo nextest run -p sc-steiner --run-ignored only measure_pd_tradeoff --no-capture`
//!
//! The benchmarks ship no placement of the movable cells and no placer is on this branch, so
//! the stand-in is: movable cells start at random positions of the core; 20 sweeps move each
//! cell to the mean of the centres of its nets (nets of up to 100 pins, fixed cells stay);
//! then x and y are each spread to a uniform distribution by rank. Nets keep their locality
//! and the design fills the core. The measurement on a placed pinned design is
//! `cargo xtask bench steiner-pd`.
//!
//! `measure_sparse_against_all_pairs` compares the Prim-Dijkstra tree on the spanning graph with
//! the tree over all pairs (`pd::grow_dense`) on random nets and, with `SC_ISPD2005`, on the ISPD
//! 2005 nets of 12 pins and more at the stand-in placement; `SC_MEASURE_MAX_PINS` caps the net
//! size. It also times the graph alone on one net of 759006 pins and on a driver below a row.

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

use sc_bookshelf::model::{Fixed, PinDir};
use sc_bookshelf::{Files, read};
use sc_core::geom::Point;

use super::{SteinerKnobs, Tree, steiner_counted};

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

/// Reads a benchmark with the Bookshelf reader of `sc-bookshelf`: the cells, the nets and the core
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
    let base = SteinerKnobs::new(11, 0.45);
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

/// The largest path length from the driver to a sink, and the sum over the sinks.
fn radius(t: &Tree, n: usize) -> (f64, f64) {
    let mut len = vec![0_i64; t.nodes.len()];
    for &(p, c) in &t.edges {
        let (a, b) = (t.nodes[p as usize], t.nodes[c as usize]);
        len[c as usize] = len[p as usize]
            + (i64::from(a.x) - i64::from(b.x)).abs()
            + (i64::from(a.y) - i64::from(b.y)).abs();
    }
    let max = len[1..n].iter().copied().max().unwrap_or(0);
    (max as f64, len[1..n].iter().sum::<i64>() as f64)
}

/// The largest number of tree edges at one node.
fn max_degree(t: &Tree) -> usize {
    let mut d = vec![0_usize; t.nodes.len()];
    for &(a, b) in &t.edges {
        d[a as usize] += 1;
        d[b as usize] += 1;
    }
    d.into_iter().max().unwrap_or(0)
}

/// One net built by the graph and by all pairs: wirelength, radius and path sum ratios, the
/// times in s, the work of the graph and its largest degree.
#[derive(Default, Clone, Copy)]
struct Cmp {
    nets: f64,
    wl: f64,
    rad: f64,
    pl: f64,
    worst_wl: f64,
    worst_rad: f64,
    t_sparse: f64,
    t_dense: f64,
    work: f64,
    deg: usize,
    /// Nets whose radius is more than 5 and 20 percent above the all-pairs tree.
    rad5: f64,
    rad20: f64,
}

#[allow(
    clippy::disallowed_methods,
    reason = "a measurement that prints build times; no result depends on them"
)]
fn compare(pins: &[(Point, u32)], alpha: f64, acc: &mut Cmp) {
    let lut = super::Lut::load().unwrap();
    let k = SteinerKnobs::new(1, alpha);
    let n = pins.len();
    let t0 = std::time::Instant::now();
    let (s, work) = super::steiner_with(pins, &k, lut, super::pd::tree);
    let t1 = std::time::Instant::now();
    let (d, _) = super::steiner_with(pins, &k, lut, super::pd::tree_dense);
    let t2 = std::time::Instant::now();
    let (rs, ps) = radius(&s, n);
    let (rd, pd) = radius(&d, n);
    let wl = s.length() as f64 / (d.length() as f64).max(1.0);
    let rad = rs / rd.max(1.0);
    acc.nets += 1.0;
    acc.wl += wl;
    acc.rad += rad;
    acc.pl += ps / pd.max(1.0);
    acc.worst_wl = acc.worst_wl.max(wl);
    acc.worst_rad = acc.worst_rad.max(rad);
    acc.rad5 += f64::from(u8::from(rad > 1.05));
    acc.rad20 += f64::from(u8::from(rad > 1.2));
    acc.t_sparse += (t1 - t0).as_secs_f64();
    acc.t_dense += (t2 - t1).as_secs_f64();
    acc.work += work as f64;
    acc.deg = acc.deg.max(max_degree(&s));
}

fn print_cmp(label: &str, alpha: f64, a: &Cmp) {
    println!(
        "{label:>24} alpha {alpha:.2} nets {:>6} WL {:.4} (max {:.4}) radius {:.4} (max {:.4}, >5% {:.2}%, >20% {:.2}%) PL {:.4} time graph {:.4} s all pairs {:.4} s work/net {:.0} max degree {}",
        a.nets,
        a.wl / a.nets,
        a.worst_wl,
        a.rad / a.nets,
        a.worst_rad,
        100.0 * a.rad5 / a.nets,
        100.0 * a.rad20 / a.nets,
        a.pl / a.nets,
        a.t_sparse,
        a.t_dense,
        a.work / a.nets,
        a.deg
    );
}

/// The Prim-Dijkstra tree on the spanning graph against the tree over all pairs (both with the
/// same Steinerisation): random nets, nets on placement rows and, with `SC_ISPD2005`, the nets
/// of 12 pins and more of the ISPD 2005 benchmarks at the stand-in placement. Run with
/// `nix develop .#bench -c cargo nextest run -p sc-steiner --cargo-profile release
/// --run-ignored only measure_sparse_against_all_pairs --no-capture`.
#[test]
#[ignore = "measurement"]
#[allow(
    clippy::disallowed_methods,
    reason = "a measurement that prints build times; no result depends on them"
)]
fn measure_sparse_against_all_pairs() {
    let max_n: usize = std::env::var("SC_MEASURE_MAX_PINS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(40_000);
    let alphas = [0.0, 0.45, 1.0];
    for (kind, rows) in [("uniform", false), ("rows", true)] {
        for (n, nets) in [
            (100, 200),
            (1000, 20),
            (5000, 4),
            (10_000, 2),
            (20_000, 1),
            (40_000, 1),
        ] {
            if n > max_n {
                continue;
            }
            for &alpha in &alphas {
                let mut acc = Cmp::default();
                for c in 0..nets {
                    let mut s = (n as u64) * 1_000_003 + c;
                    let pins: Vec<(Point, u32)> = (0..n)
                        .map(|i| {
                            let mut x = (next(&mut s) % 1_000_000) as i32;
                            let mut y = (next(&mut s) % 1_000_000) as i32;
                            if rows {
                                // sky130 hd: sites of 0.46 um, rows of 2.72 um, in nm.
                                x -= x % 460;
                                y -= y % 2720;
                            }
                            (Point { x, y }, u32::try_from(i).unwrap())
                        })
                        .collect();
                    compare(&pins, alpha, &mut acc);
                }
                print_cmp(&format!("{kind} {n}"), alpha, &acc);
            }
        }
    }
    // The graph alone: one net of the size of the largest net of redmule (759006 pins), and a
    // driver below a row of sinks, where every sink has the driver as a graph neighbour.
    let lut = super::Lut::load().unwrap();
    for &alpha in &alphas {
        let k = SteinerKnobs::new(1, alpha);
        let mut s = 759_006_u64;
        let pins: Vec<(Point, u32)> = (0..759_006)
            .map(|i| {
                let x = (next(&mut s) % 4_000_000) as i32;
                let y = (next(&mut s) % 4_000_000) as i32;
                (Point { x, y }, i)
            })
            .collect();
        let t0 = std::time::Instant::now();
        let (t, work) = steiner_counted(&pins, &k, lut);
        println!(
            "uniform 759006 alpha {alpha:.2} graph only: {:.2} s work {work} max degree {}",
            t0.elapsed().as_secs_f64(),
            max_degree(&t)
        );
        for n in [2000_i32, 20_000] {
            let mut pins = vec![(Point { x: 0, y: 0 }, 0_u32)];
            pins.extend((1..n).map(|i| (Point { x: i - n / 2, y: n }, i.unsigned_abs())));
            let t0 = std::time::Instant::now();
            let (t, work) = steiner_counted(&pins, &k, lut);
            println!(
                "row of {n} above the driver alpha {alpha:.2} graph only: {:.3} s work {work} max degree {}",
                t0.elapsed().as_secs_f64(),
                max_degree(&t)
            );
        }
    }
    let Ok(root) = std::env::var("SC_ISPD2005") else {
        return;
    };
    let buckets: [(usize, usize); 4] = [(12, 63), (64, 255), (256, 4095), (4096, usize::MAX)];
    let mut acc = vec![vec![Cmp::default(); buckets.len()]; alphas.len()];
    let mut largest = 0;
    for name in DESIGNS {
        let dir = Path::new(&root).join(name);
        let (mut cells, raw, core) = read_design(&dir, name);
        place(&mut cells, &raw, core);
        for net in to_nets(&cells, &raw) {
            let n = net.pins.len();
            if n > max_n {
                continue;
            }
            if let Some(b) = buckets.iter().position(|&(lo, hi)| n >= lo && n <= hi) {
                largest = largest.max(n);
                for (a, &alpha) in alphas.iter().enumerate() {
                    compare(&net.pins, alpha, &mut acc[a][b]);
                }
            }
        }
        eprintln!("{name} done");
    }
    for (a, &alpha) in alphas.iter().enumerate() {
        for (b, c) in acc[a].iter().enumerate() {
            let (lo, hi) = buckets[b];
            print_cmp(&format!("ISPD05 {lo}-{hi}"), alpha, c);
        }
    }
    println!("largest ISPD 2005 net compared: {largest} pins");
}

/// FLUTE at every degree against the Prim-Dijkstra tree at `alpha = 0.45` on large nets: the
/// time of one build on one thread, the wirelength, the radius and the path length (PL), FLUTE
/// over Prim-Dijkstra. Uniform pins in a square whose side grows with the root of the pin
/// count (a constant pin density), the driver the first pin. `SC_MEASURE_MAX_PINS` caps the
/// largest net (default 759006, the largest net of the PULP design `redmule`).
#[test]
#[ignore = "measurement"]
#[allow(
    clippy::disallowed_methods,
    reason = "a measurement that prints build times; no result depends on them"
)]
fn measure_flute_against_pd_on_large_nets() {
    let max_n: usize = std::env::var("SC_MEASURE_MAX_PINS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(759_006);
    let lut = super::Lut::load().unwrap();
    println!(
        "pins nets | WL F/PD | radius F/PD | PL F/PD | time FLUTE s | time PD s | work FLUTE | work PD"
    );
    for (n, nets) in [
        (12_usize, 2000_u64),
        (50, 500),
        (100, 200),
        (250, 100),
        (1000, 20),
        (5000, 4),
        (20_000, 2),
        (100_000, 1),
        (759_006, 1),
    ] {
        if n > max_n {
            continue;
        }
        #[allow(
            clippy::cast_precision_loss,
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a side in nm"
        )]
        let side = ((n as f64).sqrt() * 5000.0) as u64 + 1;
        let (mut wl, mut rad, mut pl) = ([0.0_f64; 2], [0.0_f64; 2], [0.0_f64; 2]);
        let (mut time, mut work) = ([0.0_f64; 2], [0_u64; 2]);
        for c in 0..nets {
            let mut s = (n as u64) * 7_000_003 + c;
            let pins: Vec<(Point, u32)> = (0..n)
                .map(|i| {
                    let x = (next(&mut s) % side) as i32;
                    let y = (next(&mut s) % side) as i32;
                    (Point { x, y }, u32::try_from(i).unwrap())
                })
                .collect();
            for (k, knobs) in [
                SteinerKnobs::new(usize::MAX, 0.45),
                SteinerKnobs::new(1, 0.45),
            ]
            .iter()
            .enumerate()
            {
                let t0 = std::time::Instant::now();
                let (t, w) = super::steiner_counted(&pins, knobs, lut);
                time[k] += t0.elapsed().as_secs_f64();
                work[k] += w;
                wl[k] += t.length() as f64;
                rad[k] += radius(&t, n).0;
                pl[k] += path_stats(&t, n).0;
            }
        }
        println!(
            "{n} {nets} | {:.4} | {:.4} | {:.4} | {:.4} | {:.4} | {} | {}",
            wl[0] / wl[1],
            rad[0] / rad[1],
            pl[0] / pl[1],
            time[0],
            time[1],
            work[0],
            work[1]
        );
    }
}
