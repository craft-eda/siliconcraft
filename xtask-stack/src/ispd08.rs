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

pub mod stage;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result, bail};
use craft_api::live::Live;
use craft_core::geom::{Point, Rect};
use craft_core::id::LayerId;
use craft_kernel::Job;
use sc_grid::capacity::{CapacityMap, LayerMap, TRACK_FRAC_BITS};
use sc_grid::tiles::TileGrid;
use sc_route::{
    GVia, GridRun, LogisticCost, MazeStore, Negotiation, PatternDp, PatternRouter, PlacedView,
    RouteEstimateKnobs, RouteGlobalKnobs, RouteGrid, RouteMazeKnobs, RouterParts, RowUnits,
};
use sc_routefmt::ispd08::{Problem, RouteNet, Segment};
use serde::Deserialize;
use stage::{Saved, Stage, StageRow};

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
    /// The stage to start at: the state saved at the end of the stage before it is loaded.
    pub from_stage: Stage,
    /// The stage to stop after.
    pub to_stage: Stage,
    /// Where the state, stage and iteration files of each design go.
    pub state_dir: PathBuf,
    /// The engine of `route.global` (`maze` or `nthu`; the knob default when `None`).
    pub engine: Option<String>,
    /// Print the overflow after each iteration of the engine.
    pub curve: bool,
}

/// The designs of the fast set: they route in about two minutes or less at full thread count on
/// an idle host (measured per design, see the benchmark page).
pub const QUICK: [&str; 4] = ["adaptec2", "adaptec4", "newblue1", "newblue2"];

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

/// The routes of a test run.
#[cfg(test)]
struct Routed<'a> {
    nets: Vec<RouteNet<'a>>,
}

/// A router on one problem, whose stages run one at a time.
struct Session<'a> {
    p: &'a Problem<'a>,
    router: PatternRouter,
    view: View<'a>,
    skipped: usize,
    wrong_way: usize,
    /// The report of the last rip-up and reroute.
    report: Option<sc_route::NegotiationReport>,
}

impl<'a> Session<'a> {
    /// The router of `route.global` on the capacity of the problem.
    fn new(
        p: &'a Problem<'a>,
        iterations: Option<i64>,
        engine: Option<&str>,
    ) -> Result<Session<'a>> {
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
        let router = PatternRouter::new(RouterParts {
            grid,
            cost: Box::new(base),
            topology: Box::new(
                sc_route::global_topology(&gk.engine, 11, 0.45)
                    .map_err(|d| anyhow::anyhow!("{}", d.message))?,
            ),
            assign: Box::new(PatternDp),
            pin_layer: 0,
            z: ek.z,
            window: sc_route::router::WINDOW,
            schedule: sc_route::router::Schedule::default(),
            negotiation,
        });
        let nets = routed_nets(p);
        let skipped = p.nets.len() - nets.len();
        Ok(Session {
            p,
            router,
            view: View { problem: p, nets },
            skipped,
            wrong_way,
            report: None,
        })
    }

    /// The first stage: the pattern routes.
    fn estimate(&mut self) -> Result<()> {
        self.router
            .estimate(&self.view, &Job::default())
            .map_err(|d| anyhow::anyhow!("{}", d.message))
    }

    /// Rip-up and reroute from `from` to `to`; the report of its iterations.
    fn negotiate(
        &mut self,
        from: sc_route::Stage,
        to: sc_route::Stage,
        main_end: &mut dyn FnMut(&MazeStore, &[u8]),
    ) -> Result<sc_route::NegotiationReport> {
        let rep = self
            .router
            .route_stages(&Job::default(), &Live::none(), from, to, main_end)
            .map_err(|d| anyhow::anyhow!("{}", d.message))?;
        self.report = Some(rep.clone());
        Ok(rep)
    }

    /// The routes of `maze` (the current ones when `None`) as the state a later stage starts
    /// from.
    fn saved(&self, stage: Stage, maze: Option<&MazeStore>, tries: &[u8]) -> Saved {
        let mut routes = Vec::new();
        let (mut runs, mut vias) = (Vec::new(), Vec::new());
        for k in 0..self.view.nets.len() {
            self.wires(maze, k, &mut runs, &mut vias);
            if !runs.is_empty() || !vias.is_empty() {
                routes.push((
                    u32::try_from(k).unwrap_or(u32::MAX),
                    runs.clone(),
                    vias.clone(),
                ));
            }
        }
        Saved {
            stage: Some(stage),
            tries: tries.to_vec(),
            routes,
        }
    }

    /// Puts a saved state in place of the routes (after `estimate`, which gives the pins).
    fn load(&mut self, s: &Saved) -> Result<()> {
        if let Some(l) = s.routes.last()
            && l.0 as usize >= self.view.nets.len()
        {
            bail!(
                "the state holds net {} of a design with {} nets",
                l.0,
                self.view.nets.len()
            );
        }
        self.router.load_routes(s.store(), &s.tries);
        Ok(())
    }

    /// The route of net `k` of the view in `maze` (the current routes when `None`).
    fn wires(
        &self,
        maze: Option<&MazeStore>,
        k: usize,
        runs: &mut Vec<GridRun>,
        vias: &mut Vec<GVia>,
    ) {
        match maze {
            Some(m) => self.router.wires_in(m, k, runs, vias),
            None => self.router.wires(k, runs, vias),
        }
    }

    /// The routes of the nets that needed one, in the contest form, from `maze` (the current
    /// routes when `None`).
    fn route_nets(&self, maze: Option<&MazeStore>) -> Vec<RouteNet<'a>> {
        let (p, router, view) = (self.p, &self.router, &self.view);
        let mut out = Vec::with_capacity(view.nets.len());
        let (mut runs, mut vias) = (Vec::new(), Vec::new());
        for (k, &pn) in view.nets.iter().enumerate() {
            self.wires(maze, k, &mut runs, &mut vias);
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
        out
    }
}

/// Routes `p` with `route.global`'s engine on the capacity of the problem, all stages at once.
///
/// # Errors
/// A problem the router cannot take (pins not on layer 1, a grid beyond the router's limits)
/// or a router error.
#[cfg(test)]
fn route<'a>(p: &'a Problem<'a>, iterations: Option<i64>) -> Result<Routed<'a>> {
    let mut s = Session::new(p, iterations, None)?;
    s.estimate()?;
    s.negotiate(
        sc_route::Stage::Main,
        sc_route::Stage::Refine,
        &mut |_, _| {},
    )?;
    Ok(Routed {
        nets: s.route_nets(None),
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
    /// What the contest script printed for the final routes (when the run reached the end).
    verdict: Option<Verdict>,
    /// The stages this run did, with the metrics at their end.
    stages: Vec<StageRow>,
    wall: f64,
    iterations: u32,
}

/// The iteration rows of one stage in router units: overflow in wires (the demand above the
/// capacity of the edges in wires of the layer, summed), the wire length estimated from the
/// demand in tiles, a via level one tile.
fn iteration_rows(
    stage: Stage,
    rep: &sc_route::NegotiationReport,
    side: u64,
    whole: bool,
) -> Vec<String> {
    #[allow(clippy::cast_precision_loss, reason = "reporting")]
    let side_f = side.max(1) as f64;
    rep.iterations
        .iter()
        .filter(|s| match stage {
            Stage::Initial => s.iteration == 0,
            Stage::Main => s.iteration > 0 && (whole || !s.refine),
            Stage::Refine => s.iteration > 0 && s.refine,
        })
        .map(|s| {
            #[allow(clippy::cast_precision_loss, reason = "reporting")]
            let (of, mof, wl) = (
                s.overflow as f64 / (256.0 * side_f),
                s.max_overflow as f64 / (256.0 * side_f),
                s.demand as f64 / side_f + s.vias as f64,
            );
            format!(
                "{}\t{}\t{}\t{:.1}\t{:.1}\t{:.0}\t{}\t{}",
                stage.name(),
                s.iteration,
                s.overflowed,
                of,
                mof,
                wl,
                s.vias,
                s.rerouted
            )
        })
        .collect()
}

fn to_router(s: Stage) -> sc_route::Stage {
    match s {
        Stage::Initial => sc_route::Stage::Initial,
        Stage::Main => sc_route::Stage::Main,
        Stage::Refine => sc_route::Stage::Refine,
    }
}

/// The first and last stage of rip-up and reroute of a run from `from` to `to` (`to` is at least
/// `Main`).
fn negotiate_range(from: Stage, to: Stage) -> (Stage, Stage) {
    (
        if from <= Stage::Main {
            Stage::Main
        } else {
            Stage::Refine
        },
        if to == Stage::Refine {
            Stage::Refine
        } else {
            Stage::Main
        },
    )
}

/// Writes the iteration rows of a stage.
fn write_iterations(path: &Path, rows: &[String]) -> Result<()> {
    let mut text = format!("{}\n", stage::ITER_HEADER);
    for l in rows {
        text.push_str(l);
        text.push('\n');
    }
    std::fs::write(path, text).with_context(|| path.display().to_string())
}

/// Loads the state saved at the end of `prev` into `s` for a run that starts at `from`.
fn load_previous(
    s: &mut Session<'_>,
    name: &str,
    dir: &Path,
    from: Stage,
    prev: Stage,
) -> Result<()> {
    let path = stage::state_path(dir, name, prev);
    let t = Instant::now();
    let saved = Saved::load(&path).with_context(|| {
        format!(
            "`--from-stage {}` needs the state at the end of `{}`; run that stage first",
            from.name(),
            prev.name()
        )
    })?;
    if saved.stage != Some(prev) {
        bail!("{} holds the state of another stage", path.display());
    }
    s.load(&saved)?;
    eprintln!(
        "{name}: loaded the state of `{}` ({} nets) in {:.1} s",
        prev.name(),
        saved.routes.len(),
        t.elapsed().as_secs_f64()
    );
    Ok(())
}

/// Runs the stages `from` to `to` of one design, writes the state and the TSV files of each
/// stage into `dir`, and returns the rows and the routes at the end of the last stage.
fn run_stages<'a>(
    name: &str,
    problem: &'a Problem<'a>,
    opts: &Options,
    dir: &Path,
) -> Result<(Vec<StageRow>, Session<'a>)> {
    let (from, to) = (opts.from_stage, opts.to_stage);
    let nthu = opts.engine.as_deref() == Some("nthu");
    if nthu && from != Stage::Initial {
        bail!("the `nthu` engine runs as one stage: `--from-stage` is `initial` only");
    }
    let mut s = Session::new(problem, opts.iterations, opts.engine.as_deref())?;
    let t0 = Instant::now();
    s.estimate()?;
    let est = t0.elapsed().as_secs_f64();
    if let Some(prev) = from.before() {
        load_previous(&mut s, name, dir, from, prev)?;
    }
    let side = u64::from(problem.tile.0.min(problem.tile.1));
    let mut rows = Vec::new();
    let finish = |s: &Session<'_>,
                  stage: Stage,
                  maze: Option<&MazeStore>,
                  tries: &[u8],
                  iterations: u32,
                  wall_s: f64,
                  iter_rows: &[String]|
     -> Result<StageRow> {
        let m = stage::evaluate(problem, &s.route_nets(maze))?;
        s.saved(stage, maze, tries)
            .save(&stage::state_path(dir, name, stage))?;
        write_iterations(
            &dir.join(format!("{name}.{}.iters.tsv", stage.name())),
            iter_rows,
        )?;
        Ok(StageRow {
            stage,
            metrics: m,
            iterations,
            wall_s,
        })
    };
    if from == Stage::Initial {
        let row = finish(&s, Stage::Initial, None, &[], 0, est, &[])?;
        rows.push(row);
    }
    if to >= Stage::Main {
        let (a, b) = negotiate_range(from, to);
        let mut snap: Option<(MazeStore, Vec<u8>, Instant)> = None;
        let t = Instant::now();
        let rep = s.negotiate(to_router(a), to_router(b), &mut |m, tr| {
            snap = Some((m.clone(), tr.to_vec(), Instant::now()));
        })?;
        let end = Instant::now();
        let tries = s.router.tries().to_vec();
        let count = |st: Stage| {
            u32::try_from(iteration_rows(st, &rep, side, false).len()).unwrap_or(u32::MAX)
        };
        if a == Stage::Main {
            let (maze, trs, at) = match &snap {
                Some((m, tr, at)) => (Some(m), tr.as_slice(), *at),
                None => (None, tries.as_slice(), end),
            };
            let it = iteration_rows(Stage::Main, &rep, side, false);
            let row = finish(
                &s,
                Stage::Main,
                maze,
                trs,
                count(Stage::Main),
                at.duration_since(t).as_secs_f64(),
                &it,
            )?;
            rows.push(row);
            if b == Stage::Refine {
                let it = iteration_rows(Stage::Refine, &rep, side, false);
                let row = finish(
                    &s,
                    Stage::Refine,
                    None,
                    &tries,
                    count(Stage::Refine),
                    end.duration_since(at).as_secs_f64(),
                    &it,
                )?;
                rows.push(row);
            }
        } else {
            let it = iteration_rows(Stage::Refine, &rep, side, false);
            let row = finish(
                &s,
                Stage::Refine,
                None,
                &tries,
                count(Stage::Refine),
                end.duration_since(t).as_secs_f64(),
                &it,
            )?;
            rows.push(row);
        }
    }
    stage::merge_rows(&dir.join(format!("{name}.stages.tsv")), &rows)?;
    Ok((rows, s))
}

/// Writes the final routes, has the contest script score them and requires its numbers to equal
/// those of the harness evaluator on the last stage. `paths` are the script folder, the input
/// file and the folder for the route file.
fn final_check(
    name: &str,
    session: &Session<'_>,
    rows: &[StageRow],
    paths: (&Path, &Path, &Path),
    remove: bool,
) -> Result<Verdict> {
    let (eval, file, dir) = paths;
    let out_path = dir.join(format!("{name}.route"));
    {
        let nets = session.route_nets(None);
        let f = std::fs::File::create(&out_path)?;
        let mut w = std::io::BufWriter::new(f);
        sc_routefmt::ispd08::write(&mut w, &nets)?;
        std::io::Write::flush(&mut w)?;
    }
    let v = evaluate(eval, file, &out_path)?;
    if let Some(last) = rows.last() {
        let m = last.metrics;
        if (m.tof, m.mof, m.wl) != (v.tof, v.mof, v.wl) {
            bail!(
                "{name}: the harness evaluator gives TOF {} MOF {} WL {} where eval2008.pl gives {} {} {}",
                m.tof,
                m.mof,
                m.wl,
                v.tof,
                v.mof,
                v.wl
            );
        }
    }
    if remove {
        std::fs::remove_file(&out_path).ok();
    }
    Ok(v)
}

/// Prints the overflow of each iteration when asked, and returns the via levels of the routes.
fn report_curve(name: &str, session: &Session<'_>, curve: bool) -> Result<u64> {
    if curve && let Some(rep) = &session.report {
        for i in &rep.iterations {
            eprintln!(
                "{name}: curve iteration {}{} overflowed {} overflow {}",
                i.iteration,
                if i.refine { " (refine)" } else { "" },
                i.overflowed,
                i.overflow
            );
        }
    }
    Ok(session
        .router
        .totals()
        .map_err(|d| anyhow::anyhow!("{}", d.message))?
        .vias)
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
    if opts.from_stage > opts.to_stage {
        bail!(
            "`--from-stage {}` is after `--to-stage {}`",
            opts.from_stage.name(),
            opts.to_stage.name()
        );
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
    std::fs::create_dir_all(&opts.state_dir)?;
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
        let (rows, session) = run_stages(name, &problem, opts, &opts.state_dir)?;
        let wall: f64 = rows.iter().map(|r| r.wall_s).sum();
        let iterations: u32 = rows.iter().map(|r| r.iterations).sum();
        let via_levels = report_curve(name, &session, opts.curve)?;
        eprintln!(
            "{name}: read {read:.1} s, route {wall:.1} s, {iterations} iterations, {via_levels} vias, {} nets routed, {} skipped, {} wrong-way adjustments ignored, peak {} MiB",
            session.view.nets.len(),
            session.skipped,
            session.wrong_way,
            peak_rss_mib()
        );
        let verdict = if opts.to_stage == Stage::Refine && !opts.no_eval {
            Some(final_check(
                name,
                &session,
                &rows,
                (&eval, &file, &dir),
                opts.keep.is_none(),
            )?)
        } else {
            None
        };
        results.push(Result1 {
            name: name.to_owned(),
            verdict,
            stages: rows,
            wall,
            iterations,
        });
    }
    if opts.keep.is_none() {
        std::fs::remove_dir(&dir).ok();
    }
    if opts.read_only {
        return Ok(());
    }
    stage_table(&reference, &results);
    if opts.to_stage == Stage::Refine && !opts.no_eval {
        report(&reference, &results)
    } else {
        Ok(())
    }
}

/// Prints the stage table: per design and stage the contest metrics at the end of the stage,
/// the iterations and wall time, and the pinned reference row (the final result of NTHU-Route
/// 2.0, which is the end of the last stage).
fn stage_table(reference: &Reference, results: &[Result1]) {
    println!(
        "{:<10} {:<8} {:>7} {:>9} {:>6} {:>11} {:>9} {:>5} {:>8}",
        "design", "stage", "pairs", "TOF", "MOF", "WL", "vias", "iter", "wall s"
    );
    for r in results {
        for row in &r.stages {
            let m = &row.metrics;
            println!(
                "{:<10} {:<8} {:>7} {:>9} {:>6} {:>11} {:>9} {:>5} {:>8.1}",
                r.name,
                row.stage.name(),
                m.pairs,
                m.tof,
                m.mof,
                m.wl,
                m.vias,
                row.iterations,
                row.wall_s
            );
        }
        if let Some(refrow) = reference.benchmark.get(&r.name) {
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "a pinned table value"
            )]
            let wl = (refrow.wl * reference.source.scale).round() as u64;
            println!(
                "{:<10} {:<8} {:>7} {:>9} {:>6} {:>11} {:>9} {:>5} {:>8}",
                r.name, "ref", "-", refrow.tof, "-", wl, "-", "-", "-"
            );
        }
    }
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
    use std::fmt::Write as _;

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
            stages: Vec::new(),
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
        let e = route(&p, Some(1)).err().unwrap();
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
        let r = route(&p, Some(5)).unwrap();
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

    /// A 12 by 12 grid with four layers and 120 nets that cross the middle: more wires than the
    /// edges of any cut hold, so the router has overflow to negotiate.
    fn crowded() -> String {
        let mut t = String::from(
            "grid 12 12 4\nvertical capacity 0 2 0 2\nhorizontal capacity 2 0 2 0\n\
minimum width 1 1 1 1\nminimum spacing 0 0 0 0\nvia spacing 0 0 0 0\n0 0 10 10\nnum net 120\n",
        );
        let mut x = 12345_u64;
        let mut next = |m: u64| {
            x = x
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (x >> 33) % m
        };
        for k in 0..120 {
            let (a, b) = (next(4), 8 + next(4));
            let (ra, rb) = (next(12), next(12));
            let _ = write!(
                t,
                "n{k} {k} 2 1\n{} {} 1\n{} {} 1\n",
                a * 10 + 5,
                ra * 10 + 5,
                b * 10 + 5,
                rb * 10 + 5
            );
        }
        t.push_str("0\n");
        t
    }

    fn options(dir: &Path, from: Stage, to: Stage) -> Options {
        Options {
            only: Vec::new(),
            iterations: Some(6),
            no_eval: true,
            read_only: false,
            keep: None,
            from_stage: from,
            to_stage: to,
            state_dir: dir.to_path_buf(),
            engine: None,
            curve: false,
        }
    }

    #[test]
    fn every_stage_has_a_row_a_state_and_iteration_rows_and_the_state_reloads_to_the_row() {
        let text = crowded();
        let (p, _) = sc_routefmt::ispd08::read(&text, "crowded").unwrap();
        let dir = tempfile::tempdir().unwrap();
        let o = options(dir.path(), Stage::Initial, Stage::Refine);
        let (rows, _) = run_stages("crowded", &p, &o, dir.path()).unwrap();
        let stages: Vec<Stage> = rows.iter().map(|r| r.stage).collect();
        assert_eq!(stages, Stage::ALL);
        // The estimate overflows, and a stage never ends worse than the one before it.
        assert!(rows[0].metrics.tof > 0, "the design must overflow at first");
        assert!(
            rows[2].metrics.tof <= rows[0].metrics.tof,
            "{:?}",
            rows.iter().map(|r| r.metrics).collect::<Vec<_>>()
        );
        assert!(rows[2].metrics.tof <= rows[1].metrics.tof);
        assert_eq!(rows[0].iterations, 0);
        assert!(rows[1].iterations > 0 && rows[1].iterations <= 6);
        for r in &rows {
            let m = r.metrics;
            assert!(m.wl > 0 && m.vias > 0 && m.mof <= m.tof && m.pairs <= m.tof);
            // The state of the stage reloads into a fresh router to the same metrics.
            let saved = Saved::load(&stage::state_path(dir.path(), "crowded", r.stage)).unwrap();
            assert_eq!(saved.stage, Some(r.stage));
            let mut s = Session::new(&p, Some(6), None).unwrap();
            s.estimate().unwrap();
            s.load(&saved).unwrap();
            let again = stage::evaluate(&p, &s.route_nets(None)).unwrap();
            assert_eq!(again, m, "stage {}", r.stage.name());
        }
        // The files next to the run: rows by stage, iterations per stage.
        let tsv = std::fs::read_to_string(dir.path().join("crowded.stages.tsv")).unwrap();
        assert_eq!(stage::read_rows(&tsv).unwrap().len(), 3);
        let iters = std::fs::read_to_string(dir.path().join("crowded.main.iters.tsv")).unwrap();
        assert_eq!(iters.lines().count(), 1 + rows[1].iterations as usize);
        assert!(iters.starts_with(stage::ITER_HEADER));
    }

    #[test]
    fn a_later_stage_starts_from_the_saved_one_and_is_the_same_each_time() {
        let text = crowded();
        let (p, _) = sc_routefmt::ispd08::read(&text, "crowded").unwrap();
        let dir = tempfile::tempdir().unwrap();
        let (full, _) = run_stages(
            "crowded",
            &p,
            &options(dir.path(), Stage::Initial, Stage::Main),
            dir.path(),
        )
        .unwrap();
        assert_eq!(full.len(), 2);
        let refine = options(dir.path(), Stage::Refine, Stage::Refine);
        let (a, _) = run_stages("crowded", &p, &refine, dir.path()).unwrap();
        let (b, _) = run_stages("crowded", &p, &refine, dir.path()).unwrap();
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].stage, Stage::Refine);
        assert_eq!(
            (a[0].metrics, a[0].iterations),
            (b[0].metrics, b[0].iterations)
        );
        // It starts from the main stage: no worse than it, and the main row is kept.
        assert!(a[0].metrics.tof <= full[1].metrics.tof);
        let tsv = std::fs::read_to_string(dir.path().join("crowded.stages.tsv")).unwrap();
        let rows = stage::read_rows(&tsv).unwrap();
        assert_eq!(rows[&Stage::Main].metrics, full[1].metrics);
        assert_eq!(rows[&Stage::Refine].metrics, a[0].metrics);
    }

    #[test]
    fn a_stage_with_no_state_before_it_says_which_stage_to_run_first() {
        let text = crowded();
        let (p, _) = sc_routefmt::ispd08::read(&text, "crowded").unwrap();
        let dir = tempfile::tempdir().unwrap();
        let e = run_stages(
            "crowded",
            &p,
            &options(dir.path(), Stage::Main, Stage::Main),
            dir.path(),
        )
        .err()
        .unwrap();
        assert!(
            format!("{e:#}").contains("needs the state at the end of `initial`"),
            "{e:#}"
        );
    }

    #[test]
    fn the_stages_of_one_run_end_where_the_whole_run_ends() {
        // The staged run is the run of `route.global`: its last stage is the whole route.
        let text = crowded();
        let (p, _) = sc_routefmt::ispd08::read(&text, "crowded").unwrap();
        let dir = tempfile::tempdir().unwrap();
        let (rows, _) = run_stages(
            "crowded",
            &p,
            &options(dir.path(), Stage::Initial, Stage::Refine),
            dir.path(),
        )
        .unwrap();
        let whole = route(&p, Some(6)).unwrap();
        let m = stage::evaluate(&p, &whole.nets).unwrap();
        assert_eq!(rows[2].metrics, m);
    }

    #[test]
    fn the_nthu_engine_has_a_row_for_the_plane_at_the_end_of_each_stage_on_layers() {
        let text = crowded();
        let (p, _) = sc_routefmt::ispd08::read(&text, "crowded").unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut o = options(dir.path(), Stage::Initial, Stage::Refine);
        o.engine = Some("nthu".to_owned());
        let (rows, s) = run_stages("crowded", &p, &o, dir.path()).unwrap();
        let stages: Vec<Stage> = rows.iter().map(|r| r.stage).collect();
        assert_eq!(stages, [Stage::Initial, Stage::Main, Stage::Refine]);
        assert!(rows[0].metrics.tof > 0);
        assert!(
            rows[2].metrics.tof <= rows[0].metrics.tof,
            "{:?}",
            rows.iter().map(|r| r.metrics).collect::<Vec<_>>()
        );
        // The last row is the final route as the evaluator takes it.
        let m = stage::evaluate(&p, &s.route_nets(None)).unwrap();
        assert_eq!(rows[2].metrics, m);
        // The iteration rows of the two stages are the plane's, one file each.
        for (st, row) in [(Stage::Main, &rows[1]), (Stage::Refine, &rows[2])] {
            let it = std::fs::read_to_string(
                dir.path().join(format!("crowded.{}.iters.tsv", st.name())),
            )
            .unwrap();
            assert_eq!(it.lines().count(), 1 + row.iterations as usize, "{st:?}");
        }
        o.from_stage = Stage::Refine;
        let e = run_stages("crowded", &p, &o, dir.path()).err().unwrap();
        assert!(format!("{e:#}").contains("`initial` only"), "{e:#}");
    }
}
