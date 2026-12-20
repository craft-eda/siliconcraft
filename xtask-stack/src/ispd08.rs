//! `cargo xtask bench ispd2008`: route the ISPD 2008 global routing benchmarks with `sc-route`,
//! write the routes in the contest format, run the contest evaluator `eval2008.pl` on them and
//! compare overflow and wirelength with the pinned table `bench/reference/ispd2008.toml`.
//!
//! The benchmarks (`SC_ISPD2008`) and the evaluator (`SC_ISPD2008_EVAL`) come from nix
//! (`nix/ispd2008.nix`, `nix/ispd2008-eval.nix`, in `nix develop .#bench`). The evaluator is
//! run as a `perl` process and never copied into the repository. Not part of CI.
//!
//! The contest model counts capacity per edge between two tiles. The router counts demand per
//! tile and layer (design page `design/routing/global-routing`), so the capacity of a tile is
//! the smaller capacity of its edges on the layer's preferred direction, in wires of the
//! layer (capacity over minimum width plus minimum spacing). The contest evaluator decides
//! the overflow; nothing here is trusted for it.

#![allow(
    clippy::many_single_char_names,
    reason = "coordinates and tile indices of a grid"
)]
#![allow(
    clippy::disallowed_methods,
    reason = "a benchmark command prints wall time; it never reaches a result"
)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result, bail};
use sc_core::geom::{Point, Rect};
use sc_core::id::LayerId;
use sc_grid::capacity::{CapacityMap, LayerMap, TRACK_FRAC_BITS};
use sc_grid::tiles::TileGrid;
use sc_kernel::Job;
use sc_route::{
    LogisticCost, Negotiation, PatternDp, PatternRouter, PlacedView, RouteEstimateKnobs,
    RouteGlobalKnobs, RouteGrid, RouteMazeKnobs, RouterParts, RowUnits, SteinerTopology,
};
use sc_routefmt::ispd08::{Problem, RouteNet, Segment};
use sc_steiner::SteinerKnobs;
use serde::Deserialize;

/// The 16 benchmarks of the contest.
pub const NAMES: [&str; 16] = [
    "adaptec1", "adaptec2", "adaptec3", "adaptec4", "adaptec5", "bigblue1", "bigblue2", "bigblue3",
    "bigblue4", "newblue1", "newblue2", "newblue3", "newblue4", "newblue5", "newblue6", "newblue7",
];

/// The pinned reference table, relative to the workspace root.
const REFERENCE: &str = "bench/reference/ispd2008.toml";

/// Nets with more pins than this need no route (contest page, "Router Evaluation and Ranking").
const MAX_PINS: usize = 1000;

#[derive(Deserialize)]
struct Reference {
    source: Source,
    benchmark: BTreeMap<String, Row>,
}

#[derive(Deserialize)]
struct Source {
    citation: String,
    url: String,
    retrieved: String,
    unit: String,
    scale: f64,
}

#[derive(Deserialize)]
struct Row {
    /// Total overflow.
    tof: u64,
    /// Wirelength in units of `scale`.
    wl: f64,
    /// Where this row was read.
    source: String,
}

/// What `bench ispd2008` does.
pub struct Options {
    /// Only these benchmarks (all when empty).
    pub only: Vec<String>,
    /// The most rip-up and reroute iterations (the knob default when `None`).
    pub iterations: Option<i64>,
    /// Do not run the evaluator (read, route, write only).
    pub no_eval: bool,
    /// Only read the benchmarks and print their size.
    pub read_only: bool,
    /// Keep the route files in this folder.
    pub keep: Option<PathBuf>,
    /// The engine of `route.global` (`maze` or `nthu`; the knob default when `None`).
    pub engine: Option<String>,
    /// Print the overflow after each iteration of the engine.
    pub curve: bool,
}

/// The pins of the nets that need a route, as the router's view.
struct View<'a> {
    problem: &'a Problem<'a>,
    /// Net of the problem per net of the view.
    nets: Vec<u32>,
}

impl PlacedView for View<'_> {
    fn net_count(&self) -> usize {
        self.nets.len()
    }

    fn pins(&self, net: usize, out: &mut Vec<Point>) {
        out.clear();
        out.extend(
            self.problem
                .pins_of(self.nets[net] as usize)
                .iter()
                .map(|p| Point {
                    x: i32::try_from(p.x).unwrap_or(i32::MAX),
                    y: i32::try_from(p.y).unwrap_or(i32::MAX),
                }),
        );
    }
}

/// Whether each layer prefers x. A layer with capacity in one direction only has that
/// direction; a layer with none follows the alternation of its neighbour.
fn directions(p: &Problem<'_>) -> Result<Vec<bool>> {
    let n = p.layers();
    let mut d: Vec<Option<bool>> = (0..n)
        .map(
            |l| match (p.horizontal_capacity[l] > 0, p.vertical_capacity[l] > 0) {
                (true, false) => Ok(Some(true)),
                (false, true) => Ok(Some(false)),
                (false, false) => Ok(None),
                (true, true) => bail!("layer {} has capacity in both directions", l + 1),
            },
        )
        .collect::<Result<_>>()?;
    if d.iter().all(Option::is_none) {
        bail!("no layer has capacity");
    }
    // Fill upwards from the first known layer, then downwards.
    let first = d.iter().position(Option::is_some).unwrap_or(0);
    for l in first + 1..n {
        if d[l].is_none() {
            d[l] = d[l - 1].map(|h| !h);
        }
    }
    for l in (0..first).rev() {
        d[l] = d[l + 1].map(|h| !h);
    }
    Ok(d.into_iter().map(|h| h.unwrap_or(true)).collect())
}

/// The capacity of the edges: per layer, the capacity of each edge between two tiles along the
/// layer's direction in wires, with 8 fractional bits, held by the tile further along (the
/// edge view of the router; the first tile of a row or column holds 0). Returns the layers and the number of
/// adjustments on the non-preferred direction of a layer, which are not used.
fn capacity(p: &Problem<'_>) -> Result<(CapacityMap, usize)> {
    let (nx, ny) = (p.tiles_x as usize, p.tiles_y as usize);
    let dirs = directions(p)?;
    let n = p.layers();
    // Per layer the capacity of the edge from a tile to its right (up) neighbour.
    let mut edge: Vec<Vec<u32>> = (0..n)
        .map(|l| {
            let c = if dirs[l] {
                p.horizontal_capacity[l]
            } else {
                p.vertical_capacity[l]
            };
            vec![c; nx * ny]
        })
        .collect();
    let mut wrong_way = 0;
    for a in &p.adjustments {
        let l = (a.from.2 - 1) as usize;
        let horizontal_edge = a.from.1 == a.to.1;
        if horizontal_edge != dirs[l] {
            wrong_way += 1;
            continue;
        }
        let (x, y) = if horizontal_edge {
            (a.from.0.min(a.to.0), a.from.1)
        } else {
            (a.from.0, a.from.1.min(a.to.1))
        };
        edge[l][y as usize * nx + x as usize] = a.capacity;
    }
    let area = Rect {
        lo: Point {
            x: i32::try_from(p.lower_left.0)?,
            y: i32::try_from(p.lower_left.1)?,
        },
        hi: Point {
            x: i32::try_from(
                u64::from(p.lower_left.0) + u64::from(p.tile.0) * u64::from(p.tiles_x),
            )?,
            y: i32::try_from(
                u64::from(p.lower_left.1) + u64::from(p.tile.1) * u64::from(p.tiles_y),
            )?,
        },
    };
    let grid = TileGrid::new(area, i32::try_from(p.tile.0)?, i32::try_from(p.tile.1)?)
        .map_err(|d| anyhow::anyhow!("{}", d.message))?;
    let mut layers = Vec::with_capacity(n);
    for l in 0..n {
        let pitch = p.minimum_width[l]
            .checked_add(p.minimum_spacing[l])
            .map(u64::from)
            .with_context(|| {
                format!(
                    "layer {}: minimum width {} plus spacing {} does not fit 32 bits",
                    l + 1,
                    p.minimum_width[l],
                    p.minimum_spacing[l]
                )
            })?
            .max(1);
        let fixed = |cap: u32| -> u32 {
            u32::try_from((u64::from(cap) << TRACK_FRAC_BITS) / pitch).unwrap_or(u32::MAX)
        };
        let mut tracks = vec![0_u32; nx * ny];
        for y in 0..ny {
            for x in 0..nx {
                let t = y * nx + x;
                // The edge from this tile to the next along the layer is held by the next
                // tile (the edge view of `sc_grid::CapacityMap::edges`).
                let next = if dirs[l] {
                    (x + 1 < nx).then_some(t + 1)
                } else {
                    (y + 1 < ny).then_some(t + nx)
                };
                if let Some(n) = next {
                    tracks[n] = fixed(edge[l][t]);
                }
            }
        }
        layers.push(LayerMap {
            id: LayerId::new(u32::try_from(l)?),
            horizontal: dirs[l],
            tracks,
            track_count: 0,
            total_dbu: 0,
            blocked_dbu: 0,
        });
    }
    let map =
        CapacityMap::from_layers(grid, layers).map_err(|d| anyhow::anyhow!("{}", d.message))?;
    Ok((map, wrong_way))
}

/// The nets that need a route: at most 1000 pins and pins in more than one tile.
fn routed_nets(p: &Problem<'_>) -> Vec<u32> {
    (0..p.nets.len())
        .filter(|&k| {
            let pins = p.pins_of(k);
            if pins.len() > MAX_PINS || pins.len() < 2 {
                return false;
            }
            let t0 = p.tile_of(pins[0].x, pins[0].y);
            pins.iter().any(|q| p.tile_of(q.x, q.y) != t0)
        })
        .map(|k| u32::try_from(k).unwrap_or(u32::MAX))
        .collect()
}

/// The result of routing one problem.
pub struct Routed<'a> {
    /// The routes of the nets that needed one, in net order.
    pub nets: Vec<RouteNet<'a>>,
    /// The nets without a route (a single tile or more than 1000 pins).
    pub skipped: usize,
    /// Adjustments in the non-preferred direction of their layer, which the router ignores.
    pub wrong_way: usize,
    /// Rip-up and reroute iterations run.
    pub iterations: u32,
    /// Via levels of the routes.
    pub vias: u64,
    /// What each iteration left: (iteration, overflowed edges, overflow in tracks of the
    /// plane or DBU times 256 of the grid, refinement stage).
    pub curve: Vec<(u32, u64, i128, bool)>,
}

/// Routes `p` with `route.global`'s engine on the capacity of the problem.
///
/// # Errors
/// A problem the router cannot take (pins not on layer 1, a grid beyond the router's limits)
/// or a router error.
pub fn route<'a>(
    p: &'a Problem<'a>,
    iterations: Option<i64>,
    engine: Option<&str>,
) -> Result<Routed<'a>> {
    if p.pins.iter().any(|q| q.layer != 1) {
        bail!("a pin is not on layer 1; the router takes its pins on the lowest layer");
    }
    if let Some(k) = (0..p.nets.len()).find(|&k| p.is_wide(k)) {
        let wide = (0..p.nets.len()).filter(|&k| p.is_wide(k)).count();
        bail!(
            "IGR0006: {wide} nets are wider than the minimum width of a layer (the first is `{}` with width {}); the evaluator charges them their own width and the capacity model does not",
            p.nets[k].name,
            p.nets[k].minimum_width
        );
    }
    let (cap, wrong_way) = capacity(p)?;
    let grid = RouteGrid::from_edges(cap).map_err(|d| anyhow::anyhow!("{}", d.message))?;
    let ek = RouteEstimateKnobs::default();
    let mut gk = RouteGlobalKnobs::default();
    if let Some(i) = iterations {
        gk.iterations = i;
        gk.nthu_iterations = i;
    }
    if let Some(e) = engine {
        e.clone_into(&mut gk.engine);
    }
    let mk = RouteMazeKnobs::default();
    // The contest counts one tile of wire per via, so a via costs one tile side.
    let side = u64::from(p.tile.0.min(p.tile.1));
    let base = LogisticCost::new(ek.congestion_weight, ek.slope, side);
    // The contest has no units or layer names: the rows count in tiles on layers M1, M2, ...
    let rows = RowUnits {
        dbu_per_um: 1,
        layers: (1..=p.layers()).map(|i| format!("M{i}")).collect(),
    };
    let negotiation = Negotiation::from_knobs(&gk, &mk, base.clone(), side, rows);
    let mut router = PatternRouter::new(RouterParts {
        grid,
        cost: Box::new(base),
        topology: Box::new(
            SteinerTopology::new(SteinerKnobs::new(11, 0.45))
                .map_err(|d| anyhow::anyhow!("{}", d.message))?,
        ),
        assign: Box::new(PatternDp),
        pin_layer: 0,
        z: ek.z,
        window: sc_route::router::WINDOW,
        negotiation,
    });
    let nets = routed_nets(p);
    let skipped = p.nets.len() - nets.len();
    let view = View { problem: p, nets };
    let rep = router
        .route(&view, &Job::default())
        .map_err(|d| anyhow::anyhow!("{}", d.message))?;
    let via_levels = router
        .totals()
        .map_err(|d| anyhow::anyhow!("{}", d.message))?
        .vias;
    let mut out = Vec::with_capacity(view.nets.len());
    let (mut runs, mut vias) = (Vec::new(), Vec::new());
    for (k, &pn) in view.nets.iter().enumerate() {
        router.wires(k, &mut runs, &mut vias);
        let net = &p.nets[pn as usize];
        let at = |c: u16, r: u16| p.centre(u32::from(c), u32::from(r));
        let mut segments = Vec::with_capacity(runs.len() + vias.len());
        for r in &runs {
            let l = u32::from(r.layer) + 1;
            let (a, b) = if router.grid().horizontal(usize::from(r.layer)) {
                (at(r.lo, r.line), at(r.hi, r.line))
            } else {
                (at(r.line, r.lo), at(r.line, r.hi))
            };
            segments.push(Segment {
                from: (a.0, a.1, l),
                to: (b.0, b.1, l),
            });
        }
        for (x, y, lo, hi) in
            merge_vias(&vias.iter().map(|g| (g.x, g.y, g.layer)).collect::<Vec<_>>())
        {
            let c = at(x, y);
            segments.push(Segment {
                from: (c.0, c.1, u32::from(lo) + 1),
                to: (c.0, c.1, u32::from(hi) + 2),
            });
        }
        out.push(RouteNet {
            name: net.name,
            id: net.id,
            segments,
        });
    }
    Ok(Routed {
        nets: out,
        skipped,
        wrong_way,
        iterations: rep.runs(),
        vias: via_levels,
        curve: rep
            .iterations
            .iter()
            .map(|i| (i.iteration, i.overflowed, i.overflow, i.refine))
            .collect(),
    })
}

/// Vias `(x, y, lower layer)` as stacks `(x, y, lowest layer, highest lower layer)`: a via listed
/// twice counts once, and vias at one tile on adjacent layers become one stack.
fn merge_vias(vias: &[(u16, u16, u8)]) -> Vec<(u16, u16, u8, u8)> {
    let mut v = vias.to_vec();
    v.sort_unstable();
    v.dedup();
    let mut out = Vec::new();
    let mut i = 0;
    while i < v.len() {
        let (x, y, lo) = v[i];
        let mut hi = lo;
        while i + 1 < v.len() && v[i + 1].0 == x && v[i + 1].1 == y && v[i + 1].2 == hi + 1 {
            hi += 1;
            i += 1;
        }
        out.push((x, y, lo, hi));
        i += 1;
    }
    out
}

/// What the contest evaluator printed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Verdict {
    /// Total overflow.
    pub tof: u64,
    /// Maximum overflow.
    pub mof: u64,
    /// Wirelength, vias included.
    pub wl: u64,
    /// Pins the script reports as not attached to the route of their net (`net N pin (...)
    /// not attached`). The script neither stops nor writes `ERROR` for them.
    pub unattached: u64,
}

/// Parses the output of `eval2008.pl`: the result line `<in>, <out>  TotOF MaxOF WL` and the
/// lines `net N pin (x,y,l) not attached`.
fn parse_verdict(text: &str) -> Result<Verdict> {
    let line = text
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty() && !l.starts_with("File Names"))
        .context("the evaluator printed nothing")?;
    let t: Vec<&str> = line.split_whitespace().collect();
    if t.len() < 3 {
        bail!("cannot read the evaluator line `{line}`");
    }
    let n = |s: &str| -> Result<u64> { s.parse().with_context(|| format!("`{s}` in `{line}`")) };
    let unattached = text
        .lines()
        .filter(|l| l.starts_with("net ") && l.trim_end().ends_with(" not attached"))
        .count();
    Ok(Verdict {
        tof: n(t[t.len() - 3])?,
        mof: n(t[t.len() - 2])?,
        wl: n(t[t.len() - 1])?,
        unattached: u64::try_from(unattached).unwrap_or(u64::MAX),
    })
}

fn evaluate(eval: &Path, input: &Path, output: &Path) -> Result<Verdict> {
    let out = std::process::Command::new("perl")
        .arg(eval.join("eval2008.pl"))
        .arg(input)
        .arg(output)
        .output()
        .context("cannot run perl")?;
    let text = String::from_utf8_lossy(&out.stdout);
    let err = String::from_utf8_lossy(&out.stderr);
    if !out.status.success() || err.contains("ERROR") {
        bail!(
            "eval2008.pl failed: {}{}",
            err.lines().take(5).collect::<Vec<_>>().join("; "),
            text.lines().take(3).collect::<Vec<_>>().join("; ")
        );
    }
    parse_verdict(&text)
}

fn env_dir(var: &str, hint: &str) -> Result<PathBuf> {
    match std::env::var_os(var) {
        Some(d) => Ok(PathBuf::from(d)),
        None => bail!("{var} is not set; run inside `nix develop .#bench` ({hint})"),
    }
}

fn peak_rss_mib() -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find_map(|l| l.strip_prefix("VmHWM:"))
                .and_then(|v| {
                    v.split_whitespace()
                        .next()
                        .and_then(|x| x.parse::<u64>().ok())
                })
        })
        .map_or(0, |kb| kb / 1024)
}

struct Result1 {
    name: String,
    verdict: Option<Verdict>,
    wall: f64,
    iterations: u32,
}

/// Runs the suite and applies the gate.
///
/// # Errors
/// An input that cannot be read or routed, an evaluator failure, or a missed gate.
pub fn run(root: &Path, opts: &Options) -> Result<()> {
    let bench = env_dir("SC_ISPD2008", "nix/ispd2008.nix")?;
    let eval = env_dir("SC_ISPD2008_EVAL", "nix/ispd2008-eval.nix")?;
    let text = std::fs::read_to_string(root.join(REFERENCE)).context(REFERENCE)?;
    let reference: Reference = toml::from_str(&text).context(REFERENCE)?;
    for n in &opts.only {
        if !NAMES.contains(&n.as_str()) {
            bail!("unknown benchmark `{n}`");
        }
    }
    let names: Vec<&str> = NAMES
        .iter()
        .copied()
        .filter(|n| opts.only.is_empty() || opts.only.iter().any(|o| o == n))
        .collect();
    let dir = match &opts.keep {
        Some(d) => {
            std::fs::create_dir_all(d)?;
            d.clone()
        }
        None => tempfile::tempdir()?.keep(),
    };
    let mut results = Vec::new();
    for name in names {
        let file = bench.join(format!("{name}.gr"));
        let src = std::fs::read_to_string(&file).with_context(|| file.display().to_string())?;
        let t0 = Instant::now();
        let (problem, notes) = sc_routefmt::ispd08::read(&src, name)
            .map_err(|e| anyhow::anyhow!("{name}: {}", e[0].message))?;
        let read = t0.elapsed().as_secs_f64();
        for n in &notes {
            eprintln!("{name}: {}", n.message);
        }
        if opts.read_only {
            eprintln!(
                "{name}: {} x {} tiles, {} layers, {} nets, {} pins, {} adjustments, read {read:.1} s",
                problem.tiles_x,
                problem.tiles_y,
                problem.layers(),
                problem.nets.len(),
                problem.pins.len(),
                problem.adjustments.len()
            );
            continue;
        }
        let t1 = Instant::now();
        let routed = route(&problem, opts.iterations, opts.engine.as_deref())?;
        let wall = t1.elapsed().as_secs_f64();
        let out_path = dir.join(format!("{name}.route"));
        {
            let f = std::fs::File::create(&out_path)?;
            let mut w = std::io::BufWriter::new(f);
            sc_routefmt::ispd08::write(&mut w, &routed.nets)?;
            std::io::Write::flush(&mut w)?;
        }
        if opts.curve {
            for (k, pairs, over, refine) in &routed.curve {
                eprintln!(
                    "{name}: curve iteration {k}{} overflowed {pairs} overflow {over}",
                    if *refine { " (refine)" } else { "" }
                );
            }
        }
        eprintln!(
            "{name}: read {read:.1} s, route {wall:.1} s, {} iterations, {} vias, {} nets routed, {} skipped, {} wrong-way adjustments ignored, peak {} MiB",
            routed.iterations,
            routed.vias,
            routed.nets.len(),
            routed.skipped,
            routed.wrong_way,
            peak_rss_mib()
        );
        let verdict = if opts.no_eval {
            None
        } else {
            Some(evaluate(&eval, &file, &out_path)?)
        };
        if opts.keep.is_none() {
            std::fs::remove_file(&out_path).ok();
        }
        results.push(Result1 {
            name: name.to_owned(),
            verdict,
            wall,
            iterations: routed.iterations,
        });
    }
    if opts.keep.is_none() {
        std::fs::remove_dir(&dir).ok();
    }
    if opts.read_only {
        return Ok(());
    }
    report(&reference, &results)
}

/// A miss per design whose route leaves a pin unattached: the script prints a line for it and
/// still scores the route, so it does not stop on it.
fn unattached_misses(results: &[Result1]) -> Vec<String> {
    results
        .iter()
        .filter_map(|r| {
            r.verdict.filter(|v| v.unattached > 0).map(|v| {
                format!(
                    "{}: {} pins not attached to their net",
                    r.name, v.unattached
                )
            })
        })
        .collect()
}

/// Prints the table and applies the gate: zero total overflow on every design the reference
/// routes with zero, no pin unattached, and the wirelength of those within +5 % geometric mean and +10 % each.
fn report(reference: &Reference, results: &[Result1]) -> Result<()> {
    let s = &reference.source;
    println!(
        "reference: {} ({}, retrieved {}); wirelength in {}",
        s.citation, s.url, s.retrieved, s.unit
    );
    println!(
        "{:<10} {:>9} {:>7} {:>11} {:>11} {:>7} {:>8} {:>5} {:>7}",
        "design", "TOF", "MOF", "WL", "WL ref", "ratio", "wall s", "iter", "unatt"
    );
    let mut misses = unattached_misses(results);
    let mut ratios = Vec::new();
    for r in results {
        let row = reference.benchmark.get(&r.name);
        let wl_ref = row.map(|x| x.wl * s.scale);
        match (&r.verdict, row) {
            (Some(v), Some(row)) => {
                #[allow(clippy::cast_precision_loss, reason = "reporting")]
                let ratio = v.wl as f64 / wl_ref.unwrap_or(f64::NAN);
                println!(
                    "{:<10} {:>9} {:>7} {:>11} {:>11.0} {:>7.3} {:>8.1} {:>5} {:>7}  (ref TOF {}; {})",
                    r.name,
                    v.tof,
                    v.mof,
                    v.wl,
                    wl_ref.unwrap_or(0.0),
                    ratio,
                    r.wall,
                    r.iterations,
                    v.unattached,
                    row.tof,
                    row.source
                );
                if row.tof == 0 {
                    if v.tof == 0 {
                        ratios.push((r.name.clone(), ratio));
                    } else {
                        misses.push(format!(
                            "{}: total overflow {} where the reference has 0",
                            r.name, v.tof
                        ));
                    }
                }
            }
            _ => println!("{:<10} not evaluated, route {:.1} s", r.name, r.wall),
        }
    }
    if ratios.is_empty() {
        println!("no design with zero overflow on both sides: no wirelength ratio");
    } else {
        #[allow(clippy::cast_precision_loss, reason = "a count")]
        let geo = (ratios.iter().map(|(_, r)| r.ln()).sum::<f64>() / ratios.len() as f64).exp();
        println!(
            "wirelength ratio geometric mean {geo:.3} over {} designs",
            ratios.len()
        );
        if geo > 1.05 {
            misses.push(format!("wirelength geometric mean {geo:.3} above 1.05"));
        }
        for (n, r) in &ratios {
            if *r > 1.10 {
                misses.push(format!("{n}: wirelength ratio {r:.3} above 1.10"));
            }
        }
    }
    if misses.is_empty() {
        println!("gate: met");
        Ok(())
    } else {
        for m in &misses {
            println!("gate miss: {m}");
        }
        bail!("the ISPD 2008 gate is not met ({} misses)", misses.len())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "test code")]

    use super::*;

    type P = (u32, u32, u32);

    const SAMPLE: &str = "grid 3 3 2\nvertical capacity 0 1\nhorizontal capacity 1 0\n\
minimum width 1 1\nminimum spacing 0 0\nvia spacing 0 0\n0 0 10 10\nnum net 1\n\
A 0 2 1\n 5  5 1\n25  5 1\n4\n1 0 1   2 0 1   0\n1 1 1   2 1 1   0\n0 0 2   0 1 2   0\n\
1 1 2   1 2 2   0\n";

    #[test]
    fn the_verdict_line_is_read() {
        let v = parse_verdict(
            "File Names(In, Out)                         Tot OF       Max OF             WL\n3d.txt, 3ds2.txt                                 1            1              2\n",
        )
        .unwrap();
        assert_eq!(
            v,
            Verdict {
                tof: 1,
                mof: 1,
                wl: 2,
                unattached: 0
            }
        );
        assert!(parse_verdict("garbage").is_err());
    }

    #[test]
    fn unattached_pins_are_counted_and_fail_the_design() {
        let text = "net n1 pin (5,5,1) not attached\nnet n2 pin (7,9,1) not attached\n\
File Names(In, Out)   Tot OF   Max OF   WL\n3d.txt, o.txt   0   0   12\n";
        let v = parse_verdict(text).unwrap();
        assert_eq!((v.tof, v.wl, v.unattached), (0, 12, 2));
        let r = |verdict| Result1 {
            name: "adaptec1".into(),
            verdict,
            wall: 0.0,
            iterations: 1,
        };
        assert_eq!(
            unattached_misses(&[r(Some(v))]),
            ["adaptec1: 2 pins not attached to their net"]
        );
        let clean = parse_verdict("File Names\n3d.txt, o.txt   0   0   12\n").unwrap();
        assert_eq!(unattached_misses(&[r(Some(clean)), r(None)]).len(), 0);
    }

    #[test]
    fn vias_listed_twice_count_once_and_stack() {
        assert_eq!(
            merge_vias(&[
                (3, 4, 1),
                (3, 4, 0),
                (3, 4, 1),
                (3, 4, 3),
                (5, 4, 0),
                (5, 4, 0)
            ]),
            [(3, 4, 0, 1), (3, 4, 3, 3), (5, 4, 0, 0)]
        );
    }

    #[test]
    fn a_layer_width_and_spacing_that_overflow_are_refused() {
        let text = SAMPLE.replace("minimum width 1 1", "minimum width 4294967295 1");
        let text = text.replace("minimum spacing 0 0", "minimum spacing 1 0");
        let (p, _) = sc_routefmt::ispd08::read(&text, "p").unwrap();
        let e = capacity(&p).err().unwrap();
        assert_eq!(
            e.to_string(),
            "layer 1: minimum width 4294967295 plus spacing 1 does not fit 32 bits"
        );
    }

    #[test]
    fn a_net_wider_than_a_layer_is_refused() {
        let text = SAMPLE.replace("A 0 2 1", "A 0 2 3");
        let (p, notes) = sc_routefmt::ispd08::read(&text, "p").unwrap();
        assert_eq!(notes[0].code(), sc_routefmt::ispd08::IGR0006);
        let e = route(&p, Some(1), None).err().unwrap();
        assert_eq!(
            e.to_string(),
            "IGR0006: 1 nets are wider than the minimum width of a layer (the first is `A` with width 3); the evaluator charges them their own width and the capacity model does not"
        );
    }

    #[test]
    fn adjustments_set_the_edge_capacity_and_the_further_tile_holds_it() {
        let (p, _) = sc_routefmt::ispd08::read(SAMPLE, "p").unwrap();
        let (cap, wrong) = capacity(&p).unwrap();
        assert_eq!(wrong, 0);
        // Layer 1 is horizontal with capacity 1 (one wire), adjusted to 0 on the edge from
        // column 1 to 2 of rows 0 and 1; layer 2 vertical, adjusted to 0 on the edge up from
        // row 0 of column 0 and from row 1 of column 1. A tile holds the edge from the
        // previous tile along its layer, so the first of a row or column holds 0.
        let one = 1_u32 << TRACK_FRAC_BITS;
        let h = &cap.layers()[0];
        assert!(h.horizontal);
        let t = |x: usize, y: usize| h.tracks[y * 3 + x];
        assert_eq!([t(0, 0), t(1, 0), t(2, 0)], [0, one, 0]);
        assert_eq!([t(0, 2), t(1, 2), t(2, 2)], [0, one, one]);
        let v = &cap.layers()[1];
        assert!(!v.horizontal);
        let u = |x: usize, y: usize| v.tracks[y * 3 + x];
        assert_eq!([u(0, 0), u(0, 1), u(0, 2)], [0, 0, one]);
        assert_eq!([u(1, 0), u(1, 1), u(1, 2)], [0, one, 0]);
    }

    #[test]
    fn an_adjustment_against_the_layer_direction_is_counted_and_not_used() {
        let text = SAMPLE.replace("4\n1 0 1", "5\n0 0 1 0 1 1   0\n1 0 1");
        let (p, _) = sc_routefmt::ispd08::read(&text, "p").unwrap();
        let (_, wrong) = capacity(&p).unwrap();
        assert_eq!(wrong, 1);
    }

    #[test]
    fn a_routed_net_connects_its_pins() {
        let (p, _) = sc_routefmt::ispd08::read(SAMPLE, "p").unwrap();
        let r = route(&p, Some(5), None).unwrap();
        assert_eq!(r.nets.len(), 1);
        // Walk the segments as a graph of (x, y, layer) points and check both pins.
        let mut edges: Vec<(P, P)> = Vec::new();
        for s in &r.nets[0].segments {
            let (a, b) = (s.from, s.to);
            let n =
                a.0.abs_diff(b.0)
                    .max(a.1.abs_diff(b.1))
                    .max(a.2.abs_diff(b.2));
            assert!(n > 0);
            // Step in unit tiles/layers.
            let step = |u: u32, w: u32| match w.cmp(&u) {
                std::cmp::Ordering::Greater => 1_i64,
                std::cmp::Ordering::Less => -1,
                std::cmp::Ordering::Equal => 0,
            };
            let (dx, dy, dl) = (step(a.0, b.0), step(a.1, b.1), step(a.2, b.2));
            let unit_x = if dx == 0 { 0 } else { 10 * dx };
            let mut cur = a;
            while cur != b {
                let next = (
                    u32::try_from(i64::from(cur.0) + unit_x).unwrap(),
                    u32::try_from(i64::from(cur.1) + 10 * dy).unwrap(),
                    u32::try_from(i64::from(cur.2) + dl).unwrap(),
                );
                edges.push((cur, next));
                cur = next;
            }
        }
        let start = (5, 5, 1);
        let mut seen = vec![start];
        let mut i = 0;
        while i < seen.len() {
            let c = seen[i];
            i += 1;
            for (a, b) in &edges {
                for (u, w) in [(a, b), (b, a)] {
                    if *u == c && !seen.contains(w) {
                        seen.push(*w);
                    }
                }
            }
        }
        assert!(
            seen.contains(&(25, 5, 1)),
            "the second pin is not reached: {seen:?}"
        );
    }
}
