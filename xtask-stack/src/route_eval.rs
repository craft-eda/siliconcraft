//! `cargo xtask bench route-eval`: our `route.global` against `OpenROAD`'s `global_route` on the
//! same placed DEFs, built on the helpers of `bench place-eval`.
//!
//! Per placement, each side runs twice under the hidden `bench corpus measure` (wall time, CPU
//! time, peak memory): once reading the library and the DEF only (the baseline), once reading
//! and global routing. The route's memory is the peak of the second run less the first.
//!
//! - `siliconcraft`: `lib.load`, `io.read_placed_def`, `route.global` on the routing grid of the kit
//!   (`place_eval::route_grid`, with its map and net files) and `io.write_guides`. Knobs from
//!   `--set` go to `siliconcraft` as they are.
//! - `OpenROAD`: the platform LEF and Liberty files, the DEF and the SDC, then the global
//!   routing script of `bench place-eval` (the platform setup of `fastroute.tcl`, which derates
//!   every layer, the per-net length files and the per-`GCell` map).
//!
//! Each side's overflow is under its own capacity model (ours: demand above the free track
//! length of an edge between two `GCell`s on a layer, held by the further `GCell`, also given in
//! tracks; `OpenROAD`: usage above its derated
//! capacity per `GCell` and layer, in tracks). Wirelength is compared between `GCell` centres and
//! in `OpenROAD`'s reported form (one `GCell` side added per straight run), per net by rank
//! correlation. Vias: ours count every via level, the pin stacks from the pin layer included;
//! `OpenROAD`'s are its final via count. The per-`GCell` congestion rank correlation compares our
//! 2D sum, which is per edge (each layer's edges are shifted half a `GCell` and the first row and
//! column hold one direction only), with `OpenROAD`'s per `GCell`: a different measure, not the
//! same quantity. Not part of CI.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::place_eval::{
    CongestionAgreement, LengthAgreement, OpenroadRoute, RUN_DIR, compare_congestion,
    compare_lengths, openroad_routing, parse_grt_layers, parse_grt_ms, parse_grt_wirelength,
    parse_openroad_map, parse_openroad_nets, parse_our_map, parse_our_nets, placements,
    platform_layers, route_script, step_times,
};
use crate::pulp::kit::Kit;
use crate::pulp::kit_wire::route_grid;
use crate::pulp::results::sha256_hex;

/// The version of the result file.
const SCHEMA_VERSION: u32 = 1;

/// Our `GCell` map and net file, in the working folder of a placement.
const MAP: &str = "out/global.tsv";
const NETS: &str = "out/global-nets.tsv";
const GUIDES: &str = "out/design.guide";
/// `OpenROAD`'s files, in the working folder.
const OR_MAP: &str = "openroad-congestion.tsv";
const OR_WIRE: &str = "openroad-wire.txt";
const OR_DETOUR: &str = "openroad-detour.txt";

/// The command line of `bench route-eval`.
pub(crate) struct Options {
    pub defs: Vec<String>,
    pub sdc: PathBuf,
    pub kit: Kit,
    pub out: Option<PathBuf>,
    pub threads: Option<u32>,
    pub timeout_s: Option<u64>,
    pub mem_cap_gib: Option<u64>,
    /// `NAME=VALUE` knobs for `siliconcraft`.
    pub sets: Vec<String>,
    /// Skip `OpenROAD`.
    pub ours_only: bool,
    /// The highest routing layer of both routers instead of the kit's.
    pub max_layer: Option<String>,
    /// `OpenROAD`'s capacity adjustment of every routing layer instead of the platform's.
    pub layer_adjustment: Option<f64>,
    /// The folder of the generated macro views (`--macros`).
    pub macros: Option<PathBuf>,
    /// `OpenROAD`'s `-congestion_iterations` instead of its default.
    pub openroad_iterations: Option<u32>,
}

/// One measured run.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub(crate) struct Cost {
    pub wall_s: f64,
    pub cpu_s: f64,
    pub max_rss_mib: u64,
    /// The peak of the run that only reads the inputs.
    pub baseline_rss_mib: u64,
    /// The wall time of the routing step alone, in ms.
    pub route_ms: Option<f64>,
}

/// What our `route.global` gave.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Ours {
    pub grid_wirelength_um: f64,
    pub run_wirelength_um: f64,
    pub wirelength_um: f64,
    pub vias: u64,
    pub overflow_um: f64,
    pub overflow_gcell_layers: u64,
    /// Our overflow in tracks: per edge and layer, the demand over the length of the holding
    /// `GCell` less the free tracks, where positive; and the edges with any.
    pub overflow_tracks: f64,
    pub overflow_gcells: u64,
    /// The overflow of the estimate the iterations start from.
    pub estimate_overflow_um: f64,
    pub iterations: u64,
    pub kept_iteration: u64,
    pub maze_nets: u64,
    pub guide_nets: u64,
    pub cost: Cost,
}

/// What `OpenROAD`'s `global_route` gave.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Theirs {
    pub grid_wirelength_um: f64,
    pub wirelength_um: f64,
    pub vias: Option<u64>,
    pub overflow_tracks: f64,
    pub overflow_gcells: u64,
    pub cost: Cost,
}

/// One row: a placement.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Row {
    pub name: String,
    pub def: String,
    pub def_sha256: String,
    pub ours: Ours,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub openroad: Option<Theirs>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lengths: Option<LengthAgreement>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub congestion: Option<CongestionAgreement>,
}

/// The result file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Results {
    pub schema_version: u32,
    pub kit: String,
    pub siliconcraft_commit: String,
    pub threads: u32,
    pub sets: Vec<String>,
    /// The highest routing layer of both routers.
    pub max_layer: String,
    /// `OpenROAD`'s layer adjustment when not the platform's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer_adjustment: Option<f64>,
    pub load_average_start: String,
    pub load_average_end: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub openroad: Option<String>,
    pub rows: Vec<Row>,
}

/// The overflow in tracks and the edges with overflow of our map file: per edge and layer the
/// demand (DBU) over the length of the `GCell` that holds the edge (along the layer's tracks,
/// from the `# directions` and `# extent` lines and the corner of each row) less the free
/// tracks (1/256 track), where positive. The last column and row may be shorter than the
/// others.
pub(crate) fn our_track_overflow(text: &str) -> Result<(f64, u64)> {
    let comment = |key: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix('#').and_then(|r| r.strip_prefix(key)))
            .map(|r| {
                r.split(['\t', ' '])
                    .filter(|w| !w.is_empty())
                    .collect::<Vec<_>>()
            })
    };
    let dirs = comment(" directions").context("the map has no directions line")?;
    let extent = comment(" extent").context("the map has no extent line")?;
    if extent.len() != 2 {
        bail!("the extent line has {} values, not 2", extent.len());
    }
    let (ex, ey): (f64, f64) = (extent[0].parse()?, extent[1].parse()?);
    let mut lines = text.lines().filter(|l| !l.starts_with('#'));
    let head: Vec<&str> = lines
        .next()
        .context("the map has no header")?
        .split('\t')
        .collect();
    let layers = head.len().saturating_sub(6) / 2;
    if head.len() != 6 + 2 * layers || layers == 0 {
        bail!("the map header has {} columns", head.len());
    }
    if dirs.len() != layers {
        bail!("the map has {} directions for {layers} layers", dirs.len());
    }
    let rows: Vec<Vec<&str>> = lines.map(|l| l.split('\t').collect()).collect();
    let mut xs = Vec::new();
    let mut ys = Vec::new();
    for f in &rows {
        if f.len() != head.len() {
            bail!("a map line has {} columns, not {}", f.len(), head.len());
        }
        xs.push(f[2].parse::<f64>()?);
        ys.push(f[3].parse::<f64>()?);
    }
    let axis = |mut v: Vec<f64>, end: f64| {
        v.sort_by(f64::total_cmp);
        v.dedup();
        v.push(end);
        v
    };
    let (xs_axis, ys_axis) = (axis(xs.clone(), ex), axis(ys.clone(), ey));
    let len = |axis: &[f64], at: f64| {
        let k = axis.partition_point(|&e| e <= at);
        axis[k.min(axis.len() - 1)] - axis[k - 1]
    };
    let (mut over, mut cells) = (0.0, 0_u64);
    for (r, f) in rows.iter().enumerate() {
        let (lx, ly) = (len(&xs_axis, xs[r]), len(&ys_axis, ys[r]));
        let mut any = false;
        for l in 0..layers {
            let side = if dirs[l] == "h" { lx } else { ly };
            let free: f64 = f[6 + l].parse::<f64>()? / 256.0;
            let demand: f64 = f[6 + layers + l].parse()?;
            let o = demand / side - free;
            if o > 1e-9 {
                over += o;
                any = true;
            }
        }
        cells += u64::from(any);
    }
    Ok((over, cells))
}

/// `Final number of vias: N` of `OpenROAD`'s global router in a log.
pub(crate) fn parse_grt_vias(log: &str) -> Option<u64> {
    log.lines()
        .rev()
        .find_map(|l| l.split("Final number of vias:").nth(1))
        .and_then(|v| v.trim().parse().ok())
}

fn metric(m: &[crate::place::ispd::Row], name: &str, iter: Option<u32>) -> Result<f64> {
    m.iter()
        .rev()
        .find(|r| r.0 == name && (iter.is_none() || r.1 == iter))
        .map(|r| r.2)
        .with_context(|| format!("the run wrote no metric `{name}`"))
}

fn flow(
    sclibs: &[PathBuf],
    def: &Path,
    g: &crate::pulp::kit_wire::RouteGrid,
    route: bool,
) -> Result<String> {
    use crate::corpus::step_text;
    use serde_json::json;
    let mut t = step_text(
        "load",
        "lib.load",
        &json!({"corner": "tt", "sclib": sclibs.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>()}),
    )?;
    t += &step_text(
        "def",
        "io.read_placed_def",
        &json!({"def": def.to_string_lossy()}),
    )?;
    if route {
        t += &step_text(
            "route",
            "route.global",
            &json!({"tile_um": g.tile_um, "min_layer": g.min_layer, "max_layer": g.max_layer,
                   "map_out": MAP, "nets_out": NETS}),
        )?;
        t += &step_text("guides", "io.write_guides", &json!({"out": GUIDES}))?;
    }
    Ok(t)
}

/// The command line of one `siliconcraft` run. The benchmarks run the self-checks of our own work
/// (`run.self_check`, off in production) unless a `--set` names the knob.
fn sc_argv(sc: &Path, file: &Path, name: &str, threads: u32, sets: &[String]) -> Vec<String> {
    let mut argv = vec![
        sc.display().to_string(),
        "run".to_owned(),
        file.display().to_string(),
        "--color".to_owned(),
        "never".to_owned(),
        "--run-dir".to_owned(),
        format!("{RUN_DIR}-{name}"),
        "--set".to_owned(),
        format!("run.threads={threads}"),
    ];
    if !sets.iter().any(|s| s.starts_with("run.self_check=")) {
        argv.push("--set".to_owned());
        argv.push("run.self_check=true".to_owned());
    }
    for s in sets {
        argv.push("--set".to_owned());
        argv.push(s.clone());
    }
    argv
}

/// Runs `siliconcraft` on `flow` in `work/<name>`; the measurement.
#[allow(
    clippy::too_many_arguments,
    reason = "the inputs of one run, passed down from `run`"
)]
fn run_sc(
    exe: &Path,
    sc: &Path,
    work: &Path,
    name: &str,
    flow: &str,
    threads: u32,
    sets: &[String],
    limits: (u64, u64),
) -> Result<crate::pulp::proctree::Measured> {
    let file = work.join(format!("{name}.toml"));
    std::fs::write(&file, flow)?;
    let argv = sc_argv(sc, &file, name, threads, sets);
    let (m, log) = crate::pulp::proc::measure(exe, work, work, name, limits.0, limits.1, &argv)?;
    if m.exit_code != Some(0) {
        bail!(
            "sc failed ({m:?}); log {}:\n{}",
            log.display(),
            crate::pulp::proc::tail(&log, 40)
        );
    }
    Ok(m)
}

/// Runs `OpenROAD` on `tcl`; the measurement and the log text.
fn run_openroad(
    exe: &Path,
    bin: &Path,
    work: &Path,
    name: &str,
    tcl: &str,
    limits: (u64, u64),
) -> Result<(crate::pulp::proctree::Measured, String)> {
    let file = work.join(format!("{name}.tcl"));
    std::fs::write(&file, tcl)?;
    let argv = [
        bin.display().to_string(),
        "-no_init".to_owned(),
        "-no_splash".to_owned(),
        "-exit".to_owned(),
        file.display().to_string(),
    ];
    let (m, log) = crate::pulp::proc::measure(exe, work, work, name, limits.0, limits.1, &argv)?;
    let text = std::fs::read_to_string(&log).unwrap_or_default();
    if m.exit_code != Some(0) {
        bail!(
            "OpenROAD failed ({m:?}); log {}:\n{}",
            log.display(),
            crate::pulp::proc::tail(&log, 40)
        );
    }
    Ok((m, text))
}

fn mib(kib: u64) -> u64 {
    kib / 1024
}

fn table(r: &Results) -> String {
    let mut t = String::new();
    let _ = writeln!(
        t,
        "threads {}; load average {} to {}; knobs {:?}; layers to {}; OpenROAD layer adjustment {}",
        r.threads,
        r.load_average_start,
        r.load_average_end,
        r.sets,
        r.max_layer,
        r.layer_adjustment
            .map_or("of the platform".to_owned(), |a| a.to_string())
    );
    for row in &r.rows {
        let o = &row.ours;
        let _ = writeln!(t, "{}:", row.name);
        let _ = writeln!(
            t,
            "  ours:     overflow {:.1} um in {} GCell-layers ({:.1} tracks in {} GCells; estimate {:.1} um), wire {:.0} um between centres, {:.0} um reported form, {:.0} um DBU, {} vias, {} iterations (kept {}), {} nets by maze, route {} ms, peak {} MiB (baseline {} MiB), wall {:.1} s, cpu {:.1} s",
            o.overflow_um,
            o.overflow_gcell_layers,
            o.overflow_tracks,
            o.overflow_gcells,
            o.estimate_overflow_um,
            o.grid_wirelength_um,
            o.run_wirelength_um,
            o.wirelength_um,
            o.vias,
            o.iterations,
            o.kept_iteration,
            o.maze_nets,
            o.cost
                .route_ms
                .map_or("-".to_owned(), |v| format!("{v:.0}")),
            o.cost.max_rss_mib,
            o.cost.baseline_rss_mib,
            o.cost.wall_s,
            o.cost.cpu_s,
        );
        if let Some(x) = &row.openroad {
            let _ = writeln!(
                t,
                "  OpenROAD: overflow {:.1} tracks in {} GCells, wire {:.0} um between centres, {:.0} um reported, {} vias, global_route {} ms, peak {} MiB (baseline {} MiB), wall {:.1} s, cpu {:.1} s",
                x.overflow_tracks,
                x.overflow_gcells,
                x.grid_wirelength_um,
                x.wirelength_um,
                x.vias.map_or("-".to_owned(), |v| v.to_string()),
                x.cost
                    .route_ms
                    .map_or("-".to_owned(), |v| format!("{v:.0}")),
                x.cost.max_rss_mib,
                x.cost.baseline_rss_mib,
                x.cost.wall_s,
                x.cost.cpu_s,
            );
        }
        if let Some(l) = &row.lengths {
            let _ = writeln!(
                t,
                "  per net: {} nets, rho {:.3} between centres ({:.0} against {:.0} um), rho {:.3} reported form ({:.0} against {:.0} um), runs {} against {}",
                l.nets,
                l.grid_spearman,
                l.ours_grid_um,
                l.openroad_grid_um,
                l.run_spearman,
                l.ours_run_um,
                l.openroad_um,
                l.ours_runs,
                l.openroad_runs
            );
        }
        if let Some(c) = &row.congestion {
            let _ = writeln!(
                t,
                "  map: utilisation rho {:.3} over {} GCells, hotspot share {:.3}",
                c.spearman, c.compared, c.hotspot_overlap
            );
        }
    }
    t
}

/// Runs the comparison and writes the result file; returns its path.
///
/// # Errors
/// A bad option, a missing tool or input, or a run that fails.
#[allow(
    clippy::too_many_lines,
    reason = "the inputs, the runs of each placement and the result file in one place"
)]
pub(crate) fn run(root: &Path, o: &Options) -> Result<PathBuf> {
    let list = placements(&o.defs)?;
    let Some(mut grid) = route_grid(o.kit) else {
        bail!("the kit has no routing grid");
    };
    let kit_max = grid.max_layer.clone();
    if let Some(m) = &o.max_layer {
        grid.max_layer.clone_from(m);
    }
    let sdc = std::path::absolute(&o.sdc)?;
    let limits = (o.timeout_s.unwrap_or(1800), o.mem_cap_gib.unwrap_or(16));
    crate::pulp::proc::check_mem_cap(limits.1, crate::pulp::proc::mem_available_kib()?)?;
    let threads = o.threads.unwrap_or_else(crate::pulp::host::physical_cores);
    let sc = crate::ref_designs::sc_binary(root)?;
    let mut kit = crate::pulp::kit::prepare(root, o.kit, &sc)?;
    // The views of the macros join the kit: their libraries for `siliconcraft`, their LEF and Liberty
    // files for `OpenROAD`.
    let mut macro_lefs = Vec::new();
    if let Some(dir) = &o.macros {
        // Absolute: each placement runs in its own folder.
        let dir = std::path::absolute(dir)
            .with_context(|| format!("cannot resolve {}", dir.display()))?;
        let (sclibs, lefs, libs) = crate::place_eval::macro_views(&dir)?;
        kit.sclibs.extend(sclibs);
        kit.libertys.extend(libs);
        macro_lefs = lefs;
    }
    let exe = std::env::current_exe().context("the xtask binary")?;
    let openroad = if o.ours_only {
        None
    } else {
        let bin = crate::reference::binary("OpenROAD", "SC_OPENROAD", "bin/openroad")?;
        let orfs = std::env::var_os("SC_ORFS")
            .map(PathBuf::from)
            .context("SC_ORFS is not set (run inside `nix develop .#ref`)")?;
        let (platform, lefs) = o.kit.platform_files()?;
        let dir = orfs.join("flow/platforms").join(platform);
        let mk = dir.join("config.mk");
        let text = std::fs::read_to_string(&mk)
            .with_context(|| format!("cannot read {}", mk.display()))?;
        let mut layers = platform_layers(&text).with_context(|| mk.display().to_string())?;
        if layers.min != grid.min_layer || layers.max != kit_max {
            bail!("the platform routing layers are not those of the grid");
        }
        layers.max.clone_from(&grid.max_layer);
        if o.max_layer.is_some() {
            // The clock layers of the platform may start above the new top.
            layers.min_clock.clone_from(&layers.min);
        }
        let version = crate::pulp::proc::tool_version(&bin, "-version")?;
        Some((bin, dir.clone(), lefs.map(|l| dir.join(l)), layers, version))
    };
    let stamp = crate::pulp::results::now_stamp();
    let work_root = root.join("out/route-eval").join(&stamp);
    let load_start = crate::pulp::host::load_average();
    let mut rows = Vec::new();
    for p in &list {
        let def = std::path::absolute(&p.def)?;
        let def_bytes =
            std::fs::read(&def).with_context(|| format!("cannot read {}", def.display()))?;
        let work = work_root.join(&p.name);
        std::fs::create_dir_all(work.join("out"))?;
        println!("{}: sc", p.name);
        let base = run_sc(
            &exe,
            &sc,
            &work,
            "sc-read",
            &flow(&kit.sclibs, &def, &grid, false)?,
            threads,
            &o.sets,
            limits,
        )?;
        let m = run_sc(
            &exe,
            &sc,
            &work,
            "sc-route",
            &flow(&kit.sclibs, &def, &grid, true)?,
            threads,
            &o.sets,
            limits,
        )?;
        let run_dir = work.join(format!("{RUN_DIR}-sc-route"));
        let mx = crate::place::ispd::metrics(&run_dir)?;
        let live = std::fs::read_to_string(run_dir.join("stream.jsonl")).unwrap_or_default();
        let route_ms = step_times(&live)
            .into_iter()
            .find(|t| t.0 == "route")
            .map(|t| t.1);
        let map_text = std::fs::read_to_string(work.join(MAP))?;
        let nets_text = std::fs::read_to_string(work.join(NETS))?;
        let (overflow_tracks, overflow_gcells) = our_track_overflow(&map_text)?;
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "counts"
        )]
        let ours = Ours {
            grid_wirelength_um: metric(&mx, "route.global.grid_wirelength_um", None)?,
            run_wirelength_um: metric(&mx, "route.global.run_wirelength_um", None)?,
            wirelength_um: metric(&mx, "route.global.wirelength_um", None)?,
            vias: metric(&mx, "route.global.vias", None)? as u64,
            overflow_um: metric(&mx, "route.global.overflow_um", None)?,
            overflow_gcell_layers: metric(&mx, "route.global.overflow_gcells", None)? as u64,
            overflow_tracks,
            overflow_gcells,
            estimate_overflow_um: metric(&mx, "route.global.iter.overflow_um", Some(0))?,
            iterations: metric(&mx, "route.global.iterations", None)? as u64,
            kept_iteration: metric(&mx, "route.global.kept_iteration", None)? as u64,
            maze_nets: metric(&mx, "route.global.maze_nets", None)? as u64,
            guide_nets: metric(&mx, "io.write_guides.nets", None)? as u64,
            cost: Cost {
                wall_s: m.wall_s,
                cpu_s: m.cpu_s,
                max_rss_mib: mib(m.max_rss_kib),
                baseline_rss_mib: mib(base.max_rss_kib),
                route_ms,
            },
        };
        let (our_nets, _) = parse_our_nets(&nets_text)?;
        let our_map = parse_our_map(&map_text)?;
        let (theirs, lengths, congestion) = match &openroad {
            Some((bin, dir, lefs, layers, _)) => {
                println!("{}: OpenROAD", p.name);
                let mut read = String::new();
                for l in lefs.iter().chain(&macro_lefs) {
                    let _ = writeln!(read, "read_lef {}", l.display());
                }
                for l in &kit.libertys {
                    let _ = writeln!(read, "read_liberty {}", l.display());
                }
                let _ = writeln!(read, "read_def {}", def.display());
                let _ = writeln!(read, "read_sdc {}", sdc.display());
                let (base, _) = run_openroad(&exe, bin, &work, "openroad-read", &read, limits)?;
                let r = OpenroadRoute {
                    platform: dir.clone(),
                    layers: layers.clone(),
                    out: work.join(OR_MAP),
                    wire: work.join(OR_WIRE),
                    detour: work.join(OR_DETOUR),
                };
                let mut script = route_script(&r);
                if let Some(a) = o.layer_adjustment {
                    // After the platform setup, before the route.
                    script = script.replacen(
                        "global_route ",
                        &format!(
                            "set_global_routing_layer_adjustment {}-{} {a}\nglobal_route ",
                            grid.min_layer, grid.max_layer
                        ),
                        1,
                    );
                }
                if let Some(n) = o.openroad_iterations {
                    script = script.replacen(
                        "global_route -allow_congestion",
                        &format!("global_route -allow_congestion -congestion_iterations {n}"),
                        1,
                    );
                }
                let tcl = read.clone() + &script;
                let (m, log) = run_openroad(&exe, bin, &work, "openroad-route", &tcl, limits)?;
                let map = parse_openroad_map(&std::fs::read_to_string(&r.out)?)?;
                let routing = openroad_routing(&map);
                let wire = std::fs::read_to_string(&r.wire)?;
                let detour = std::fs::read_to_string(&r.detour)?;
                let theirs = Theirs {
                    grid_wirelength_um: parse_grt_layers(&log).iter().map(|x| x.1).sum(),
                    wirelength_um: parse_grt_wirelength(&wire)?,
                    vias: parse_grt_vias(&log),
                    overflow_tracks: routing.overflow_tracks,
                    overflow_gcells: routing.overflow_gcells,
                    cost: Cost {
                        wall_s: m.wall_s,
                        cpu_s: m.cpu_s,
                        max_rss_mib: mib(m.max_rss_kib),
                        baseline_rss_mib: mib(base.max_rss_kib),
                        route_ms: parse_grt_ms(&log),
                    },
                };
                let their_nets = parse_openroad_nets(&wire, &detour)?;
                let lengths = compare_lengths(&our_nets, &their_nets, grid.tile_um)?;
                let congestion = compare_congestion(&our_map, &map)?;
                (Some(theirs), Some(lengths), Some(congestion))
            }
            None => (None, None, None),
        };
        // The run folders hold checkpoints as large as the design; the logs and files stay.
        for d in ["sc-read", "sc-route"] {
            std::fs::remove_dir_all(work.join(format!("{RUN_DIR}-{d}"))).ok();
        }
        rows.push(Row {
            name: p.name.clone(),
            def: def.display().to_string(),
            def_sha256: sha256_hex(&def_bytes),
            ours,
            openroad: theirs,
            lengths,
            congestion,
        });
    }
    let results = Results {
        schema_version: SCHEMA_VERSION,
        kit: format!("{:?}", o.kit).to_lowercase(),
        siliconcraft_commit: crate::ref_designs::repo_commit(root),
        threads,
        sets: o.sets.clone(),
        max_layer: grid.max_layer.clone(),
        layer_adjustment: o.layer_adjustment,
        load_average_start: load_start,
        load_average_end: crate::pulp::host::load_average(),
        openroad: openroad.map(|x| x.4),
        rows,
    };
    print!("{}", table(&results));
    let out = o.out.clone().unwrap_or_else(|| {
        root.join("target/bench/route-eval")
            .join(format!("{stamp}-route-eval-{}.json", results.kit))
    });
    if let Some(d) = out.parent() {
        std::fs::create_dir_all(d)?;
    }
    std::fs::write(&out, serde_json::to_string_pretty(&results)? + "\n")?;
    println!("wrote {}", out.display());
    Ok(out)
}

#[cfg(test)]
mod tests {

    #![allow(clippy::unwrap_used, reason = "test code")]

    use super::*;

    #[test]
    fn the_run_sets_the_self_check_unless_a_set_names_it() {
        let (sc, f) = (
            std::path::Path::new("siliconcraft"),
            std::path::Path::new("f.toml"),
        );
        let argv = sc_argv(sc, f, "ours", 4, &[]);
        let at = argv.iter().position(|a| a == "run.self_check=true");
        assert!(at.is_some_and(|i| argv[i - 1] == "--set"), "{argv:?}");
        let own = sc_argv(sc, f, "ours", 4, &["run.self_check=false".to_owned()]);
        assert!(!own.iter().any(|a| a == "run.self_check=true"), "{own:?}");
        assert!(own.iter().any(|a| a == "run.self_check=false"), "{own:?}");
    }

    #[test]
    fn our_overflow_in_tracks_reads_the_map_by_layer() {
        // Two layers (m1 horizontal, m2 vertical); a 2 by 2 grid of GCells with columns of
        // 100 and 50 DBU and rows of 100 and 60. The demand of an edge is over the length of
        // the GCell that holds it along its layer.
        let head = "# comment\n# directions\th\tv\n# extent\t150 160\n\
                    column\trow\tx\ty\tdemand\tcapacity\tm1\tm2\tm1.demand\tm2.demand\n";
        // Cell (1,0) is 50 wide: m1 has 2 free tracks and 150 DBU: 3 tracks, 1 over (a nominal
        // side of 100 would give 1.5 tracks, none over). Cell (0,1) is 60 tall: m2 has 1 free
        // track and 90 DBU: 1.5 tracks, 0.5 over.
        let text = format!(
            "{head}0\t0\t0\t0\t0\t0\t512\t512\t100\t100\n\
             1\t0\t100\t0\t150\t0\t512\t512\t150\t0\n\
             0\t1\t0\t100\t90\t0\t512\t256\t0\t90\n\
             1\t1\t100\t100\t0\t0\t512\t512\t0\t0\n"
        );
        let (o, c) = our_track_overflow(&text).unwrap();
        assert!((o - 1.5).abs() < 1e-9, "{o}");
        assert_eq!(c, 2);
        assert!(our_track_overflow("a\tb\n").is_err());
    }

    #[test]
    fn the_via_count_of_the_log() {
        let log = "[INFO GRT-0197] Via related to pin nodes: 59613\n[INFO GRT-0111] Final number of vias: 73285\n";
        assert_eq!(parse_grt_vias(log), Some(73285));
        assert_eq!(parse_grt_vias("none"), None);
    }
}
