//! `cargo xtask bench ispd2024`: the ISPD 2024 global routing benchmarks through the engine of
//! `route.global`, scored by the contest evaluator.
//!
//! What the router's model does not hold of the contest's, and what the driver does about it:
//!
//! - The contest gives a capacity per cell and layer, the router takes one per edge between two
//!   tiles: an edge has the capacity of its lower cell, the cell the evaluator charges a wire
//!   over that edge to. The evaluator also charges half a track per via stack to a cell, which
//!   the router does not count.
//! - The cells of the contest differ in size at the border of the die, the router's tiles do
//!   not: the tiles have the most common size per axis, so the router's wirelength is an
//!   estimate at the border. The evaluator uses the lengths of the file.
//! - The lowest layer has capacity in the files, and the evaluator refuses a wire on it: the
//!   router gets no capacity there.
//! - A pin has several access points on several layers, the router takes one point on the
//!   lowest layer: the driver gives the tile of the first access point, and the written route
//!   has the vias between the layers of the pins and wires of the net at a tile, not the
//!   router's stack down to the lowest layer where no pin is.
//! - A net with all pins in one tile has no route in the router: the written route is the via
//!   stack over the layers of its pins, at least one via.

#![allow(
    clippy::disallowed_methods,
    reason = "a benchmark command prints wall time; it never reaches a result"
)]

use std::io::Write as _;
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
    LogisticCost, Negotiation, PatternDp, PatternRouter, PlacedView, RouteEstimateKnobs,
    RouteGlobalKnobs, RouteGrid, RouteMazeKnobs, RouterParts, RowUnits, SteinerTopology,
};
use sc_routefmt::ispd24::{Nets, Resources, RouteNet, Segment};
use sc_steiner::SteinerKnobs;

/// What `bench ispd2024` does.
pub struct Options {
    /// The designs: the file names of the inputs without `.cap` and `.net`.
    pub only: Vec<String>,
    /// The most rip-up and reroute iterations (the knob default when `None`).
    pub iterations: Option<i64>,
    /// Do not run the evaluator (read, route, write only).
    pub no_eval: bool,
    /// Keep the route files in this folder.
    pub keep: Option<PathBuf>,
    /// The engine of `route.global` (`maze`, `nthu` or `instantgr`; the knob default when
    /// `None`).
    pub engine: Option<String>,
    /// The schedule of the pattern stage, `route.estimate.schedule` (the knob default when
    /// `None`).
    pub schedule: Option<String>,
    /// Stop after the pattern stage: no rip-up and reroute.
    pub estimate_only: bool,
    /// FLUTE trees at every degree in place of the router's choice (Prim-Dijkstra above
    /// `timing.pd_degree` pins).
    pub min_length_trees: bool,
}

/// What the contest evaluator printed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Verdict {
    /// Nets whose route does not connect their pins.
    pub open: u64,
    /// The wirelength cost.
    pub wire: f64,
    /// The via cost.
    pub via: f64,
    /// The overflow cost.
    pub overflow: f64,
    /// The total cost.
    pub total: f64,
}

/// The most common value (the smallest of them when several are as common), or 1 for none.
fn most_common(v: &[u32]) -> u32 {
    let mut s = v.to_vec();
    s.sort_unstable();
    let mut best = (0, 1);
    for run in s.chunk_by(|a, b| a == b) {
        if run.len() > best.0 {
            best = (run.len(), run[0]);
        }
    }
    best.1
}

/// The tile size of the router per axis: the most common edge length.
fn tile_size(r: &Resources<'_>) -> (u32, u32) {
    (
        most_common(&r.horizontal_edge_length),
        most_common(&r.vertical_edge_length),
    )
}

/// A capacity of the file in the fixed point of the router, rounded down.
fn fixed(capacity: f64) -> u32 {
    let scaled = capacity * f64::from(1_u32 << TRACK_FRAC_BITS);
    if scaled >= f64::from(u32::MAX) {
        u32::MAX
    } else {
        // The reader gives finite capacities that are not negative, and this branch is below
        // the range of `u32`.
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "checked against the range above; rounding down is the intent"
        )]
        let v = scaled as u32;
        v
    }
}

/// The capacity of the edges: per layer, the capacity of the lower cell of each edge along the
/// layer's direction, held by the tile further along (the edge view of the router;
/// the first tile of a row or column holds 0).
fn capacity(r: &Resources<'_>) -> Result<CapacityMap> {
    let (nx, ny) = (r.size_x as usize, r.size_y as usize);
    let (tw, th) = tile_size(r);
    let area = Rect {
        lo: Point { x: 0, y: 0 },
        hi: Point {
            x: i32::try_from(u64::from(tw) * u64::from(r.size_x))?,
            y: i32::try_from(u64::from(th) * u64::from(r.size_y))?,
        },
    };
    let grid = TileGrid::new(area, i32::try_from(tw)?, i32::try_from(th)?)
        .map_err(|d| anyhow::anyhow!("{}", d.message))?;
    let mut layers = Vec::with_capacity(r.layers.len());
    for (l, layer) in r.layers.iter().enumerate() {
        let cells = &r.capacity[l * nx * ny..(l + 1) * nx * ny];
        let back = if layer.vertical { nx } else { 1 };
        let mut tracks = vec![0_u32; nx * ny];
        for y in 0..ny {
            for x in 0..nx {
                let first = if layer.vertical { y == 0 } else { x == 0 };
                // The lowest layer holds pins only: the evaluator takes no wire on it,
                // whatever capacity the file gives it.
                if !first && l > 0 {
                    let t = y * nx + x;
                    tracks[t] = fixed(cells[t - back]);
                }
            }
        }
        layers.push(LayerMap {
            id: LayerId::new(u32::try_from(l)?),
            horizontal: !layer.vertical,
            tracks,
            track_count: 0,
            total_dbu: 0,
            blocked_dbu: 0,
        });
    }
    CapacityMap::from_layers(grid, layers).map_err(|d| anyhow::anyhow!("{}", d.message))
}

/// A tile and a layer.
type Spot = (u16, u16, u8);

/// The most combinations of access points tried for a net of up to four pins.
const COMBINATIONS: usize = 1 << 16;

/// Which access point each pin of a net takes, as `InstantGR` chooses it (`net::init` of the
/// published source): for a net of up to four pins the combination with the fewest pairs of
/// pins in different columns and rows, then the one nearest the middle of the box of all
/// access points; for a larger net, or one with more than [`COMBINATIONS`] combinations, the
/// point of each pin nearest that middle. The first of equals wins.
fn choose_points(pins: &[&[Spot]]) -> Vec<usize> {
    let all = || pins.iter().flat_map(|p| p.iter());
    let span = |f: fn(&Spot) -> u16| {
        let lo = all().map(f).min().unwrap_or(0);
        let hi = all().map(f).max().unwrap_or(0);
        i64::from(lo) + i64::from(hi)
    };
    let (cx, cy) = (span(|s| s.0), span(|s| s.1));
    let off = |s: &Spot| (2 * i64::from(s.0) - cx).abs() + (2 * i64::from(s.1) - cy).abs();
    let nearest = |p: &&[Spot]| {
        let mut best = 0;
        for (i, s) in p.iter().enumerate() {
            if off(s) < off(&p[best]) {
                best = i;
            }
        }
        best
    };
    let combinations = pins
        .iter()
        .try_fold(1_usize, |n, p| n.checked_mul(p.len().max(1)))
        .unwrap_or(usize::MAX);
    if pins.len() > 4 || combinations > COMBINATIONS || pins.iter().any(|p| p.is_empty()) {
        return pins.iter().map(nearest).collect();
    }
    let mut idx = vec![0_usize; pins.len()];
    let mut best = (i64::MAX, i64::MAX, idx.clone());
    for _ in 0..combinations {
        let (mut apart, mut far) = (0_i64, 0_i64);
        for i in 0..pins.len() {
            let a = pins[i][idx[i]];
            far += off(&a);
            for j in 0..i {
                let b = pins[j][idx[j]];
                apart += i64::from(a.0 != b.0) + i64::from(a.1 != b.1);
            }
        }
        if (apart, far) < (best.0, best.1) {
            best = (apart, far, idx.clone());
        }
        // The next combination: the last pin counts fastest.
        for k in (0..pins.len()).rev() {
            idx[k] += 1;
            if idx[k] < pins[k].len() {
                break;
            }
            idx[k] = 0;
        }
    }
    best.2
}

/// The tile and the layer of every pin: the access point [`choose_points`] takes.
fn chosen_spots(n: &Nets<'_>) -> Vec<Spot> {
    let mut out = Vec::new();
    let mut spots: Vec<Vec<Spot>> = Vec::new();
    for net in &n.nets {
        spots.clear();
        spots.extend(net.pins.clone().map(|p| {
            n.access_of(p as usize)
                .iter()
                .map(|a| (a.x, a.y, a.layer))
                .collect()
        }));
        let lists: Vec<&[Spot]> = spots.iter().map(Vec::as_slice).collect();
        let pick = choose_points(&lists);
        out.extend(
            lists
                .iter()
                .zip(pick)
                .map(|(l, k)| l.get(k).copied().unwrap_or((0, 0, 0))),
        );
    }
    out
}

/// The nets that need a route in the router: pins in more than one tile.
fn routed_nets(n: &Nets<'_>, spot: &[Spot]) -> Vec<u32> {
    (0..n.nets.len())
        .filter(|&k| {
            let mut pins = n.nets[k].pins.clone().map(|p| spot[p as usize]);
            let Some(first) = pins.next() else {
                return false;
            };
            pins.any(|q| (q.0, q.1) != (first.0, first.1))
        })
        .map(|k| u32::try_from(k).unwrap_or(u32::MAX))
        .collect()
}

/// The pins of the nets that need a route, as the router's view: the centre of the tile of each
/// pin.
struct View<'a> {
    nets: &'a Nets<'a>,
    routed: Vec<u32>,
    tile: (u32, u32),
    /// The tile and the layer of every pin of `nets`.
    spot: Vec<Spot>,
}

impl PlacedView for View<'_> {
    fn net_count(&self) -> usize {
        self.routed.len()
    }

    fn pins(&self, net: usize, out: &mut Vec<Point>) {
        out.clear();
        let (tw, th) = self.tile;
        let centre = |cell: u16, side: u32| {
            i32::try_from(u64::from(cell) * u64::from(side) + u64::from(side / 2))
                .unwrap_or(i32::MAX)
        };
        out.extend(
            self.nets.nets[self.routed[net] as usize]
                .pins
                .clone()
                .map(|p| {
                    let (x, y, _) = self.spot[p as usize];
                    Point {
                        x: centre(x, tw),
                        y: centre(y, th),
                    }
                }),
        );
    }
}

/// Vias `(x, y, lower layer)` as stacks `(x, y, lowest layer, highest layer)`: a via listed twice
/// counts once, and vias at one tile on adjacent layers become one stack.
fn merge_vias(mut v: Vec<(u16, u16, u8)>) -> Vec<(u16, u16, u8, u8)> {
    v.sort_unstable();
    v.dedup();
    let mut out: Vec<(u16, u16, u8, u8)> = Vec::new();
    for (x, y, lo) in v {
        match out.last_mut() {
            Some(s) if (s.0, s.1, s.3) == (x, y, lo) => s.3 = lo + 1,
            _ => out.push((x, y, lo, lo + 1)),
        }
    }
    out
}

/// The router on one design and its routes in the contest form.
fn route<'a>(r: &Resources<'_>, n: &'a Nets<'a>, opts: &Options) -> Result<Vec<RouteNet<'a>>> {
    let grid = RouteGrid::from_edges(capacity(r)?).map_err(|d| anyhow::anyhow!("{}", d.message))?;
    let mut ek = RouteEstimateKnobs::default();
    if let Some(s) = &opts.schedule {
        s.clone_into(&mut ek.schedule);
    }
    let mut gk = RouteGlobalKnobs::default();
    if let Some(i) = opts.iterations {
        gk.iterations = i;
        gk.nthu_iterations = i;
    }
    if let Some(e) = &opts.engine {
        e.clone_into(&mut gk.engine);
    }
    let gpu = gk.engine == "instantgr";
    let mk = RouteMazeKnobs::default();
    // A via costs what its cost in the contest buys in wire, at least one unit.
    let via = r.unit_via_cost / r.unit_length_wire_cost;
    let tile = tile_size(r);
    let side = if via.is_finite() && via >= 1.0 && via < f64::from(u32::MAX) {
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "checked against the range in the condition"
        )]
        let v = via as u64;
        v
    } else {
        u64::from(tile.0.min(tile.1))
    };
    let base = LogisticCost::new(ek.congestion_weight, ek.slope, side);
    let rows = RowUnits {
        dbu_per_um: 1,
        layers: r.layers.iter().map(|l| l.name.to_owned()).collect(),
    };
    let mut negotiation = Negotiation::from_knobs(&gk, &mk, base.clone(), side, rows);
    // The overflow weights of the contest, in tiles of wire, for the `instantgr` engine.
    let tile_cost = r.unit_length_wire_cost * f64::from(tile.0.min(tile.1));
    if tile_cost > 0.0 && r.overflow_weight.len() == r.layers.len() {
        negotiation.instantgr.layer_overflow_tiles =
            r.overflow_weight.iter().map(|w| w / tile_cost).collect();
    }
    let mut router = PatternRouter::new(RouterParts {
        grid,
        cost: Box::new(base),
        topology: Box::new(
            SteinerTopology::new(if opts.min_length_trees {
                SteinerKnobs::min_length()
            } else {
                SteinerKnobs::new(11, 0.45)
            })
            .map_err(|d| anyhow::anyhow!("{}", d.message))?,
        ),
        assign: Box::new(PatternDp),
        pin_layer: 0,
        z: ek.z,
        window: sc_route::router::WINDOW,
        schedule: sc_route::router::Schedule::from_knob(&ek.schedule),
        negotiation,
    });
    let spot = chosen_spots(n);
    let view = View {
        nets: n,
        routed: routed_nets(n, &spot),
        tile,
        spot,
    };
    // The `instantgr` engine reads the trees only, so the rip-up pass would be thrown away.
    if gpu && !opts.estimate_only {
        router.estimate_first(&view, &Job::default())
    } else {
        router.estimate(&view, &Job::default())
    }
    .map_err(|d| anyhow::anyhow!("{}", d.message))?;
    if opts.estimate_only {
        return Ok(contest_routes(&router, &view));
    }
    // The pins of the contest are on several layers; the `instantgr` engine takes them.
    let mut start = vec![0_u32];
    let mut layer = Vec::new();
    for &k in &view.routed {
        layer.extend(
            n.nets[k as usize]
                .pins
                .clone()
                .map(|p| view.spot[p as usize].2),
        );
        start.push(u32::try_from(layer.len()).unwrap_or(u32::MAX));
    }
    router.set_pin_layers(start, layer);
    router
        .route_stages(
            &Job::default(),
            &Live::none(),
            sc_route::Stage::Main,
            sc_route::Stage::Refine,
            &mut |_, _| {},
        )
        .map_err(|d| anyhow::anyhow!("{}", d.message))?;
    Ok(contest_routes(&router, &view))
}

/// A wire of a route: tiles `lo` to `hi` of row or column `line` on `layer`.
#[derive(Clone, Copy, Debug)]
struct Wire {
    horizontal: bool,
    line: u16,
    lo: u16,
    hi: u16,
    layer: u8,
}

/// The vias `(x, y, lower layer)` of a net that join its pins and wires: per tile, those between
/// the lowest and the highest layer on which the net has a pin or a wire there. A via below or
/// above them joins nothing, and the evaluator charges it to the cells it passes.
fn needed_vias(
    mut vias: Vec<(u16, u16, u8)>,
    pins: &[(u16, u16, u8)],
    wires: &[Wire],
) -> Vec<(u16, u16, u8)> {
    vias.sort_unstable();
    vias.dedup();
    let mut tiles: Vec<(u16, u16)> = vias.iter().map(|v| (v.0, v.1)).collect();
    tiles.dedup();
    // Per tile with a via the lowest and the highest layer in use.
    let mut span = vec![(u8::MAX, 0_u8); tiles.len()];
    let mut touch = |x: u16, y: u16, layer: u8| {
        if let Ok(i) = tiles.binary_search(&(x, y)) {
            span[i] = (span[i].0.min(layer), span[i].1.max(layer));
        }
    };
    for &(x, y, layer) in pins {
        touch(x, y, layer);
    }
    for w in wires {
        for at in w.lo..=w.hi {
            if w.horizontal {
                touch(at, w.line, w.layer);
            } else {
                touch(w.line, at, w.layer);
            }
        }
    }
    vias.retain(|&(x, y, l)| {
        tiles
            .binary_search(&(x, y))
            .is_ok_and(|i| span[i].0 <= l && l < span[i].1)
    });
    vias
}

/// The routes of the router in the contest form, a net of the file each.
fn contest_routes<'a>(router: &PatternRouter, view: &View<'a>) -> Vec<RouteNet<'a>> {
    let n = view.nets;
    let mut out: Vec<RouteNet<'a>> = n
        .nets
        .iter()
        .map(|net| RouteNet {
            name: net.name,
            segments: Vec::new(),
        })
        .collect();
    let top = u8::try_from(router.grid().layers().saturating_sub(1)).unwrap_or(u8::MAX);
    let (mut runs, mut vias) = (Vec::new(), Vec::new());
    let mut next_routed = view.routed.iter().copied().enumerate().peekable();
    for (k, net) in n.nets.iter().enumerate() {
        let mut steps: Vec<(u16, u16, u8)> = Vec::new();
        let mut wires: Vec<Wire> = Vec::new();
        if let Some((slot, _)) = next_routed.next_if(|&(_, pn)| pn as usize == k) {
            router.wires(slot, &mut runs, &mut vias);
            wires.extend(runs.iter().map(|run| Wire {
                horizontal: router.grid().horizontal(usize::from(run.layer)),
                line: run.line,
                lo: run.lo,
                hi: run.hi,
                layer: run.layer,
            }));
            steps.extend(vias.iter().map(|g| (g.x, g.y, g.layer)));
        }
        // The router ends a route on the lowest layer; a pin above it gets the stack up to its
        // layer, and `needed_vias` then drops what hangs below the pins and wires of a tile.
        let pins: Vec<Spot> = net.pins.clone().map(|p| view.spot[p as usize]).collect();
        for &(x, y, layer) in &pins {
            steps.extend((0..layer).map(|l| (x, y, l)));
        }
        let mut steps = needed_vias(steps, &pins, &wires);
        // The evaluator takes a net with no segment as open: a net with all pins in one tile
        // on one layer gets one via.
        if steps.is_empty()
            && wires.is_empty()
            && let Some(&(x, y, layer)) = pins.first()
        {
            steps.push((
                x,
                y,
                if layer < top {
                    layer
                } else {
                    layer.saturating_sub(1)
                },
            ));
        }
        out[k].segments.extend(wires.iter().map(|w| {
            let (lo, hi, line, l) = (
                u32::from(w.lo),
                u32::from(w.hi),
                u32::from(w.line),
                u32::from(w.layer),
            );
            if w.horizontal {
                Segment {
                    from: (lo, line, l),
                    to: (hi, line, l),
                }
            } else {
                Segment {
                    from: (line, lo, l),
                    to: (line, hi, l),
                }
            }
        }));
        for (x, y, lo, hi) in merge_vias(steps) {
            out[k].segments.push(Segment {
                from: (u32::from(x), u32::from(y), u32::from(lo)),
                to: (u32::from(x), u32::from(y), u32::from(hi)),
            });
        }
    }
    out
}

/// Parses the output of the contest evaluator: the lines `Number of open nets : N` and
/// `FOR_STAT wire via overflow total`.
fn parse_verdict(text: &str) -> Result<Verdict> {
    let open = text
        .lines()
        .find_map(|l| l.strip_prefix("Number of open nets :"))
        .and_then(|v| v.trim().parse::<u64>().ok())
        .context("the evaluator printed no count of open nets")?;
    let stat = text
        .lines()
        .find_map(|l| l.strip_prefix("FOR_STAT "))
        .context("the evaluator printed no `FOR_STAT` line")?;
    let v: Vec<f64> = stat
        .split_whitespace()
        .map(|w| {
            w.parse::<f64>()
                .with_context(|| format!("`{w}` in `{stat}`"))
        })
        .collect::<Result<_>>()?;
    let [wire, via, overflow, total] = v[..] else {
        bail!("cannot read the evaluator line `FOR_STAT {stat}`");
    };
    Ok(Verdict {
        open,
        wire,
        via,
        overflow,
        total,
    })
}

fn evaluate(eval: &Path, cap: &Path, net: &Path, route: &Path) -> Result<Verdict> {
    let out = std::process::Command::new(eval)
        .args([cap, net, route])
        .output()
        .with_context(|| format!("cannot run {}", eval.display()))?;
    // The evaluator exits with 1 after a full report too, so its lines decide, not its status.
    let text = String::from_utf8_lossy(&out.stdout);
    parse_verdict(&text).with_context(|| {
        format!(
            "the evaluator ({}) gave no verdict: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
                .lines()
                .take(5)
                .collect::<Vec<_>>()
                .join("; ")
        )
    })
}

fn env_path(var: &str, what: &str) -> Result<PathBuf> {
    match std::env::var_os(var) {
        Some(d) => Ok(PathBuf::from(d)),
        None => bail!("{var} is not set; it names {what}"),
    }
}

/// Routes the named designs and prints a row per design.
///
/// # Errors
/// A missing variable or input, an input a reader refuses, a design beyond the limits of the
/// router, a router error, or an evaluator that fails or reports open nets.
pub fn run(opts: &Options) -> Result<()> {
    let bench = env_path("SC_ISPD2024", "the folder of the `.cap` and `.net` files")?;
    let eval = if opts.no_eval {
        None
    } else {
        Some(env_path(
            "SC_ISPD2024_EVAL",
            "the evaluator binary of the contest",
        )?)
    };
    if opts.only.is_empty() {
        bail!("name a design with `--only` (a file name of `SC_ISPD2024` without `.cap`)");
    }
    let dir = match &opts.keep {
        Some(d) => {
            std::fs::create_dir_all(d)?;
            d.clone()
        }
        None => tempfile::tempdir()?.keep(),
    };
    let mut open = Vec::new();
    for name in &opts.only {
        let (cap_file, net_file) = (
            bench.join(format!("{name}.cap")),
            bench.join(format!("{name}.net")),
        );
        let t0 = Instant::now();
        let cap =
            std::fs::read_to_string(&cap_file).with_context(|| cap_file.display().to_string())?;
        let (res, _) = sc_routefmt::ispd24::read_resources(&cap, &format!("{name}.cap"))
            .map_err(|e| anyhow::anyhow!("{name}.cap: {}", e[0].message))?;
        let net =
            std::fs::read_to_string(&net_file).with_context(|| net_file.display().to_string())?;
        let layers = u32::try_from(res.layers.len())?;
        let (nets, _) = sc_routefmt::ispd24::read_nets(
            &net,
            &format!("{name}.net"),
            layers,
            res.size_x,
            res.size_y,
        )
        .map_err(|e| anyhow::anyhow!("{name}.net: {}", e[0].message))?;
        let read = t0.elapsed().as_secs_f64();
        let t1 = Instant::now();
        let routes = route(&res, &nets, opts)?;
        let wall = t1.elapsed().as_secs_f64();
        let out_file = dir.join(format!("{name}.route"));
        let mut w = std::io::BufWriter::new(
            std::fs::File::create(&out_file).with_context(|| out_file.display().to_string())?,
        );
        sc_routefmt::ispd24::write_route(&mut w, &routes)?;
        w.flush()?;
        drop(w);
        eprintln!(
            "{name}: {} x {} cells, {} layers, {} nets, read {read:.1} s, route {wall:.1} s",
            res.size_x,
            res.size_y,
            res.layers.len(),
            nets.nets.len()
        );
        if let Some(eval) = &eval {
            let v = evaluate(eval, &cap_file, &net_file, &out_file)?;
            println!(
                "{name}\topen {}\twire {:.0}\tvia {:.0}\toverflow {:.0}\ttotal {:.0}\troute {wall:.1} s",
                v.open, v.wire, v.via, v.overflow, v.total
            );
            if v.open > 0 {
                open.push(format!("{name}: {} open nets", v.open));
            }
        }
        if opts.keep.is_none() {
            std::fs::remove_file(&out_file).ok();
        }
    }
    if opts.keep.is_none() {
        std::fs::remove_dir(&dir).ok();
    }
    if !open.is_empty() {
        bail!("{}", open.join("; "));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_small_net_takes_the_access_points_that_share_a_row_or_column() {
        // Two pins: the first points are in different rows and columns; the second point of
        // the first pin shares its row with the first point of the second.
        let a: &[Spot] = &[(0, 0, 1), (0, 5, 2)];
        let b: &[Spot] = &[(9, 5, 1), (9, 7, 1)];
        assert_eq!(choose_points(&[a, b]), vec![1, 0]);
        // Equal on rows and columns: the points nearest the middle of the box (4.5, 4).
        let c: &[Spot] = &[(0, 0, 1), (3, 3, 1)];
        let d: &[Spot] = &[(9, 8, 1), (6, 5, 1)];
        assert_eq!(choose_points(&[c, d]), vec![1, 1]);
        // More than four pins: each pin on its own, nearest the middle (2, 2); a tie keeps
        // the first point.
        let far: &[Spot] = &[(0, 0, 1), (2, 2, 1)];
        let tie: &[Spot] = &[(4, 4, 1), (0, 0, 1)];
        assert_eq!(
            choose_points(&[far, far, far, far, tie]),
            vec![1, 1, 1, 1, 0]
        );
        // A pin with one point has no choice.
        assert_eq!(choose_points(&[&[(1, 1, 0)], &[(2, 2, 0)]]), vec![0, 0]);
    }

    #[test]
    fn the_most_common_length_is_the_tile_size() {
        assert_eq!(most_common(&[3800, 1995, 3800, 3135, 3800]), 3800);
        assert_eq!(most_common(&[7, 5, 5, 7]), 5);
        assert_eq!(most_common(&[]), 1);
    }

    #[test]
    fn vias_on_adjacent_layers_become_one_stack() {
        let stacks = merge_vias(vec![
            (1, 1, 2),
            (1, 1, 0),
            (1, 1, 1),
            (1, 1, 1),
            (2, 1, 4),
            (1, 1, 5),
        ]);
        assert_eq!(stacks, vec![(1, 1, 0, 3), (1, 1, 5, 6), (2, 1, 4, 5)]);
    }

    #[test]
    fn an_edge_has_the_capacity_of_its_lower_cell() {
        // Three layers on a grid of 3 by 2: the pin layer, a horizontal and a vertical one. The
        // capacities fall along each direction, so the lower cell is not the smaller one.
        let cap = "3 3 2\n1 4 5 5 5\n10 10\n10\nm1 0 1\n9 9 9\n9 9 9\nm2 0 1\n3 2 1\n6 5 4\nm3 1 1\n4 5 6\n1 2 3\n";
        let (res, _) = sc_routefmt::ispd24::read_resources(cap, "t.cap").unwrap();
        let map = capacity(&res).unwrap();
        let one = 1 << TRACK_FRAC_BITS;
        let tracks = |l: usize| map.layers()[l].tracks.clone();
        assert_eq!(tracks(0), [0; 6]);
        assert_eq!(tracks(1), [0, 3 * one, 2 * one, 0, 6 * one, 5 * one]);
        assert_eq!(tracks(2), [0, 0, 0, 4 * one, 5 * one, 6 * one]);
    }

    #[test]
    fn vias_below_and_above_the_pins_and_wires_of_a_tile_are_dropped() {
        // A pin on layer 2 at (0, 5) with a horizontal wire on layer 2 from it to (4, 5), a
        // vertical wire on layer 3 through (4, 5), and a pin on layer 0 at (4, 9).
        let pins = [(0, 5, 2), (4, 9, 0)];
        let wires = [
            Wire {
                horizontal: true,
                line: 5,
                lo: 0,
                hi: 4,
                layer: 2,
            },
            Wire {
                horizontal: false,
                line: 4,
                lo: 3,
                hi: 9,
                layer: 3,
            },
        ];
        let vias = vec![
            // The stack of the first pin: nothing of it joins anything.
            (0, 5, 0),
            (0, 5, 1),
            (0, 5, 2),
            // Where the wires cross in the middle of the second: layer 2 to 3 only.
            (4, 5, 1),
            (4, 5, 2),
            (4, 5, 3),
            // The second pin under the end of the wire on layer 3.
            (4, 9, 0),
            (4, 9, 1),
            (4, 9, 2),
            (4, 9, 2),
        ];
        assert_eq!(
            needed_vias(vias, &pins, &wires),
            vec![(4, 5, 2), (4, 9, 0), (4, 9, 1), (4, 9, 2)]
        );
        // A tile with one layer in use keeps no via.
        assert_eq!(needed_vias(vec![(1, 1, 0)], &[(1, 1, 0)], &[]), vec![]);
    }

    #[test]
    fn the_evaluator_lines_give_the_verdict() {
        let text = "net a\nNumber of open nets : 2\nNumber of incompleted nets : 0\nFOR_STAT 10 20 30 60\n";
        let v = parse_verdict(text).unwrap();
        assert_eq!(
            v,
            Verdict {
                open: 2,
                wire: 10.0,
                via: 20.0,
                overflow: 30.0,
                total: 60.0
            }
        );
        assert!(parse_verdict("Number of open nets : 0\n").is_err());
        assert!(parse_verdict("FOR_STAT 1 2 3 4\n").is_err());
    }
}
