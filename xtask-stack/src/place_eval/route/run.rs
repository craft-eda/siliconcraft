//! The flows and the assembly of the routability score (see the parent module).

#![allow(
    clippy::cast_precision_loss,
    clippy::too_many_arguments,
    reason = "counts and ratios of a report; the inputs of one scoring"
)]

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use super::{
    BAND_NAMES, Envelope, GroupScore, KeptRow, KeptTable, NEAR_PIN_UM, Place, Provider,
    ProviderScore, RudyMap, TileMap, Viol, WINDOWS, WinSums,
};
use crate::pulp::kit_wire::RouteGrid;
use crate::pulp::results::sha256_hex;

/// The levels of `--route`.
pub(crate) const MAX_LEVEL: u8 = 3;

/// The clean-design envelope, committed data.
pub(crate) const ENVELOPE_FILE: &str = "bench/reference/route-envelope.toml";
/// The kept-share table, committed data.
pub(crate) const KEPT_SHARE_FILE: &str = "bench/reference/route-kept-share.toml";

/// The command line of the levels.
#[derive(Debug, Clone, Default)]
pub(crate) struct RouteOptions {
    pub level: u8,
    /// The boxes of the hot region in DBU: `[x0, y0, x1, y1]`; the union is one group.
    pub regions: Vec<[i64; 4]>,
    /// The iterations of level 3.
    pub iterations: u32,
    /// Per placement name, the log of its `place.global` (for `PLC0412`).
    pub place_logs: BTreeMap<String, PathBuf>,
}

/// `X0,Y0,X1,Y1` in DBU.
pub(crate) fn parse_region(s: &str) -> Result<[i64; 4]> {
    let v: Vec<i64> = s
        .split(',')
        .map(|p| p.trim().parse::<i64>())
        .collect::<std::result::Result<_, _>>()
        .with_context(|| format!("--region {s}: four integers in DBU, `X0,Y0,X1,Y1`"))?;
    let [x0, y0, x1, y1] = v[..] else {
        bail!("--region {s}: four integers in DBU, `X0,Y0,X1,Y1`");
    };
    if x0 >= x1 || y0 >= y1 {
        bail!("--region {s}: the box is empty");
    }
    Ok([x0, y0, x1, y1])
}

/// `NAME=FILE`.
pub(crate) fn parse_place_log(s: &str) -> Result<(String, PathBuf)> {
    let (n, f) = s
        .split_once('=')
        .with_context(|| format!("--place-log {s}: `NAME=FILE`"))?;
    Ok((n.to_owned(), PathBuf::from(f)))
}

/// The grid of a score.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct GridInfo {
    pub nx: u64,
    pub ny: u64,
    pub tile_um: f64,
    pub dbu_per_um: i64,
}

/// What a step of the level cost.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Cost {
    pub wall_s: f64,
    pub cpu_s: f64,
    pub max_rss_mib: u64,
    pub load_average: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub(crate) struct BandViol {
    pub gcells: u64,
    pub violations: u64,
}

/// The iteration 0 violations binned by the window use of one provider.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct ProviderViol {
    pub bands: [BandViol; 5],
    /// Spearman's rank correlation of the window use (117 um) with the violations of the
    /// `GCell`s of the group.
    pub spearman: f64,
    /// The error of the band means as a predictor of the violations per `GCell` (see
    /// `band_error`): 0 is perfect.
    pub band_error: f64,
}

/// Iteration 0 violations of one group.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct GroupViol {
    pub violations: u64,
    pub per_gcell: f64,
    /// By provider: `place.rudy`, `route.estimate` and `route.global`.
    pub by_provider: BTreeMap<String, ProviderViol>,
    /// The `route.global` violations per band times the kept share of the band (the table is of
    /// that provider); none without a kept-share table.
    pub predicted_residual_by_band: Option<[f64; 5]>,
    pub predicted_residual: Option<f64>,
}

/// Level 2.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Row0 {
    pub violations: u64,
    pub groups: BTreeMap<String, GroupViol>,
    pub by_class_layer: Vec<super::ClassLayer>,
    /// The masters, when the DEF and the LEF were read.
    pub masters: Vec<super::MasterRow>,
    /// The distance (um) that "near a pin" means.
    pub near_pin_um: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub(crate) struct RepairBand {
    pub gcells: u64,
    pub v0: u64,
    pub vn: u64,
    /// `vn / v0`; 0 when `v0` is 0.
    pub kept: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct GroupRepair {
    pub v0: u64,
    pub vn: u64,
    pub bands: [RepairBand; 5],
}

/// Level 3.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Repair {
    pub iterations: u32,
    pub violations: u64,
    pub groups: BTreeMap<String, GroupRepair>,
    /// The kinds left, most first.
    pub kinds: Vec<(String, String, u64)>,
}

/// The routability score of one placement.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct RouteScore {
    pub level: u8,
    pub grid: GridInfo,
    /// Whether the global placement ran the routability passes (`PLC0412` in its log); none
    /// when no log was given.
    pub passes_ran: Option<bool>,
    pub regions: Vec<[i64; 4]>,
    pub providers: BTreeMap<String, ProviderScore>,
    pub groups: BTreeMap<String, GroupScore>,
    pub row0: Option<Row0>,
    pub repair: Option<Repair>,
    pub cost: BTreeMap<String, Cost>,
    pub notes: Vec<String>,
}

/// Everything the score reads from the files.
pub(crate) struct Inputs {
    pub rudy: RudyMap,
    pub congestion: TileMap,
    pub estimate: TileMap,
    pub global: TileMap,
    pub dbu_per_um: i64,
    pub site_um2: f64,
    /// Iteration 0, and the violations after `repair_iterations`.
    pub viol0: Option<Vec<Viol>>,
    pub viol_n: Option<(u32, Vec<Viol>)>,
    pub insts: Option<Vec<super::Inst>>,
}

/// The score of the inputs. A pure function: the same inputs give the same score.
#[allow(
    clippy::too_many_lines,
    reason = "the three levels, one after the other"
)]
pub(crate) fn assemble(
    inp: &Inputs,
    opts: &RouteOptions,
    envelope: &Envelope,
    kept: Option<&KeptTable>,
) -> Result<RouteScore> {
    let t = &inp.global;
    for (name, nx, ny, side) in [
        (
            "route.estimate",
            inp.estimate.nx,
            inp.estimate.ny,
            inp.estimate.tile_dbu,
        ),
        (
            "place.congestion",
            inp.congestion.nx,
            inp.congestion.ny,
            inp.congestion.tile_dbu,
        ),
        ("place.rudy", inp.rudy.nx, inp.rudy.ny, t.tile_dbu),
    ] {
        if (nx, ny, side) != (t.nx, t.ny, t.tile_dbu) {
            bail!("the map of {name} is not on the grid of route.global");
        }
    }
    let pl = Place::new(&inp.rudy, t.tile_dbu, t.origin, inp.dbu_per_um);
    let n = t.nx * t.ny;
    let provs = [
        Provider::of_rudy("place.rudy", &inp.congestion),
        Provider::of_layers("route.estimate", &inp.estimate)?,
        Provider::of_layers("route.global", &inp.global)?,
    ];
    let mut providers = BTreeMap::new();
    for p in &provs {
        providers.insert(p.id.clone(), super::provider_score(p, n));
    }
    let sums: Vec<(&Provider, WinSums)> = provs.iter().map(|p| (p, WinSums::new(&pl, p))).collect();
    // Groups: the region and the rest, or all.
    let mut groups = BTreeMap::new();
    let mut masks: Vec<(String, Vec<bool>)> = Vec::new();
    if opts.regions.is_empty() {
        masks.push(("all".to_owned(), vec![true; n]));
    } else {
        let hot = super::group_mask(&pl, &opts.regions);
        let rest = hot.iter().map(|h| !h).collect();
        masks.push(("region".to_owned(), hot));
        masks.push(("rest".to_owned(), rest));
    }
    for (name, mask) in &masks {
        groups.insert(
            name.clone(),
            super::group_score(&pl, &sums, mask, envelope, inp.site_um2)?,
        );
    }
    let mut notes = Vec::new();
    let gsum = sums
        .iter()
        .find(|(p, _)| p.id == super::ENVELOPE_PROVIDER)
        .map(|(_, s)| s)
        .context("no route.global provider")?;
    let k117 = WINDOWS[0].1;
    let use117 = super::window_use(&pl, gsum, k117);
    let uses: Vec<(String, Vec<f64>)> = sums
        .iter()
        .map(|(p, s)| (p.id.clone(), super::window_use(&pl, s, k117)))
        .collect();
    let near_dbu = (NEAR_PIN_UM * inp.dbu_per_um as f64).round() as i64;
    let region_mask = &masks[0].1;
    let mut row0 = None;
    let mut v0g = None;
    if let Some(v0) = &inp.viol0 {
        let vg = super::per_gcell(&pl, v0);
        let mut gv = BTreeMap::new();
        for (name, mask) in &masks {
            let (_, viol) = super::by_band(&use117, &vg, mask);
            let total: f64 = viol.iter().sum();
            let (pred, pred_total) = match kept {
                Some(k) => {
                    let (p, t) = super::predicted_residual(&viol, k)?;
                    (Some(p), Some(t))
                }
                None => (None, None),
            };
            let gc = mask.iter().filter(|&&m| m).count();
            gv.insert(
                name.clone(),
                GroupViol {
                    violations: total as u64,
                    per_gcell: if gc > 0 { total / gc as f64 } else { 0.0 },
                    by_provider: uses
                        .iter()
                        .map(|(id, u)| {
                            let (c, v) = super::by_band(u, &vg, mask);
                            (
                                id.clone(),
                                ProviderViol {
                                    bands: std::array::from_fn(|b| BandViol {
                                        gcells: c[b],
                                        violations: v[b] as u64,
                                    }),
                                    spearman: super::spearman(u, &vg, mask),
                                    band_error: super::band_error(u, &vg, mask),
                                },
                            )
                        })
                        .collect(),
                    predicted_residual_by_band: pred,
                    predicted_residual: pred_total,
                },
            );
        }
        let anatomy_given = v0.iter().any(|v| v.pin_gap.is_some() || v.cell.is_some());
        if !anatomy_given && !v0.is_empty() {
            notes
                .push("no anatomy: the pin gap and the cell of a violation are missing".to_owned());
        }
        let masters = if let Some(i) = &inp.insts {
            super::by_master(&pl, v0, i, region_mask)
        } else {
            notes.push("no instance file: no per-master anatomy".to_owned());
            Vec::new()
        };
        if kept.is_none() {
            notes.push("no kept-share table: no predicted residual".to_owned());
        }
        row0 = Some(Row0 {
            violations: v0.len() as u64,
            groups: gv,
            by_class_layer: super::by_class_layer(&pl, v0, region_mask, near_dbu),
            masters,
            near_pin_um: NEAR_PIN_UM,
        });
        v0g = Some(vg);
    }
    let mut repair = None;
    if let (Some((iters, vn)), Some(vg0)) = (&inp.viol_n, &v0g) {
        let vgn = super::per_gcell(&pl, vn);
        let mut gr = BTreeMap::new();
        for (name, mask) in &masks {
            let (cells, v0b) = super::by_band(&use117, vg0, mask);
            let (_, vnb) = super::by_band(&use117, &vgn, mask);
            let bands = std::array::from_fn(|b| RepairBand {
                gcells: cells[b],
                v0: v0b[b] as u64,
                vn: vnb[b] as u64,
                kept: if v0b[b] > 0.0 { vnb[b] / v0b[b] } else { 0.0 },
            });
            gr.insert(
                name.clone(),
                GroupRepair {
                    v0: v0b.iter().sum::<f64>() as u64,
                    vn: vnb.iter().sum::<f64>() as u64,
                    bands,
                },
            );
        }
        let mut kinds: BTreeMap<(String, String), u64> = BTreeMap::new();
        for v in vn {
            *kinds.entry((v.rule.clone(), v.layer.clone())).or_default() += 1;
        }
        let mut kinds: Vec<(String, String, u64)> =
            kinds.into_iter().map(|((r, l), c)| (r, l, c)).collect();
        kinds.sort_by(|a, b| b.2.cmp(&a.2).then(a.0.cmp(&b.0)).then(a.1.cmp(&b.1)));
        kinds.truncate(12);
        repair = Some(Repair {
            iterations: *iters,
            violations: vn.len() as u64,
            groups: gr,
            kinds,
        });
    }
    Ok(RouteScore {
        level: opts.level,
        grid: GridInfo {
            nx: t.nx as u64,
            ny: t.ny as u64,
            tile_um: t.tile_dbu as f64 / inp.dbu_per_um as f64,
            dbu_per_um: inp.dbu_per_um,
        },
        passes_ran: None,
        regions: opts.regions.clone(),
        providers,
        groups,
        row0,
        repair,
        cost: BTreeMap::new(),
        notes,
    })
}

/// The kept-share rows a level 3 run supports, for the table: the whole die, or the rest of it
/// when a region is given is not what the table holds; the table is of the whole die.
pub(crate) fn kept_rows(
    s: &RouteScore,
    design: &str,
    commit: &str,
    kit: &str,
    source: &str,
) -> Result<Vec<KeptRow>> {
    let r = s.repair.as_ref().context("no level 3 result")?;
    let mut bands = [(0_u64, 0_u64); 5];
    for g in r.groups.values() {
        for (b, x) in g.bands.iter().enumerate() {
            bands[b].0 += x.v0;
            bands[b].1 += x.vn;
        }
    }
    Ok(bands
        .iter()
        .enumerate()
        .filter(|(_, b)| b.0 > 0)
        .map(|(i, b)| KeptRow {
            band: BAND_NAMES[i].to_owned(),
            kept: round6(b.1 as f64 / b.0 as f64),
            design: design.to_owned(),
            commit: commit.to_owned(),
            iterations: r.iterations,
            kit: kit.to_owned(),
            tile_um: s.grid.tile_um,
            source: source.to_owned(),
        })
        .collect())
}

fn round6(v: f64) -> f64 {
    (v * 1e6).round() / 1e6
}

/// A kept-share table as TOML text.
pub(crate) fn kept_toml(rows: &[KeptRow]) -> Result<String> {
    Ok(toml::to_string(&KeptTable { row: rows.to_vec() })?)
}

// ---------------------------------------------------------------------------------------------
// The flows.

/// The step files of a level run, in its working folder.
const RUDY_MAP: &str = "out/rudy.tsv";
const CONGESTION_MAP: &str = "out/congestion.tsv";
const ESTIMATE_MAP: &str = "out/estimate.tsv";
const GLOBAL_MAP: &str = "out/global.tsv";
const VIOLATIONS: &str = "out/violations.tsv";
const ANATOMY: &str = "out/anatomy.tsv";
const INSTANCES: &str = "out/instances.tsv";

/// The flow of a level run: the maps of the providers, and `route.detailed` when `detailed`.
/// With `maps` false only the global route and the detailed route run.
pub(crate) fn level_flow(
    sclibs: &[PathBuf],
    def: &Path,
    g: &RouteGrid,
    maps: bool,
    detailed: bool,
) -> Result<String> {
    use crate::corpus::step_text;
    use serde_json::json;
    let tile = json!({"tile_um": g.tile_um, "min_layer": g.min_layer, "max_layer": g.max_layer});
    let with = |extra: serde_json::Value| {
        let mut v = tile.clone();
        if let (Some(a), Some(b)) = (v.as_object_mut(), extra.as_object()) {
            for (k, x) in b {
                a.insert(k.clone(), x.clone());
            }
        }
        v
    };
    let mut steps = vec![
        (
            "load",
            "lib.load",
            json!({"corner": "tt", "sclib": sclibs.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>()}),
        ),
        (
            "def",
            "io.read_placed_def",
            json!({"def": def.to_string_lossy()}),
        ),
    ];
    if maps {
        steps.push((
            "rudy",
            "place.rudy",
            json!({"tile_um": g.tile_um, "map_out": RUDY_MAP}),
        ));
        steps.push((
            "congestion",
            "place.congestion",
            with(json!({"map_out": CONGESTION_MAP})),
        ));
        steps.push((
            "estimate",
            "route.estimate",
            with(json!({"map_out": ESTIMATE_MAP})),
        ));
    }
    steps.push((
        "global",
        "route.global",
        with(json!({"map_out": GLOBAL_MAP})),
    ));
    if detailed {
        steps.push((
            "detailed",
            "route.detailed",
            json!({"violations_out": VIOLATIONS, "anatomy_out": ANATOMY, "instances_out": INSTANCES}),
        ));
    }
    // The capacity of the estimate and of the global route is the one the kit plans with.
    let reserve = match &g.reserve {
        Some(r) => format!("knobs = {}\n", toml::Value::try_from(r.knobs())?),
        None => String::new(),
    };
    let mut t = String::new();
    for (path, command, params) in steps {
        t += &step_text(path, command, &params)?;
        if matches!(path, "estimate" | "global") {
            t += &reserve;
        }
        t.push('\n');
    }
    Ok(t)
}

/// One `siliconcraft` run of a level in `dir`; returns its cost.
fn run_sc(
    exe: &Path,
    sc: &Path,
    dir: &Path,
    name: &str,
    flow: &str,
    threads: u32,
    iterations: Option<u32>,
    limits: (u64, u64),
) -> Result<Cost> {
    std::fs::create_dir_all(dir.join("out"))?;
    let flow_file = dir.join("flow.toml");
    std::fs::write(&flow_file, flow)?;
    let mut argv = vec![
        sc.display().to_string(),
        "run".to_owned(),
        flow_file.display().to_string(),
        "--color".to_owned(),
        "never".to_owned(),
        "--run-dir".to_owned(),
        "run".to_owned(),
        "--set".to_owned(),
        format!("run.threads={threads}"),
    ];
    if let Some(n) = iterations {
        argv.push("--set".to_owned());
        argv.push(format!("route.detailed.iterations={n}"));
    }
    let load = crate::pulp::host::load_average();
    let (m, log) = crate::pulp::proc::measure(exe, dir, dir, name, limits.0, limits.1, &argv)?;
    if m.exit_code != Some(0) {
        bail!(
            "sc failed in {name} ({m:?}); log {}:\n{}",
            log.display(),
            crate::pulp::proc::tail(&log, 40)
        );
    }
    // The checkpoints are as large as the design.
    std::fs::remove_dir_all(dir.join("run")).ok();
    Ok(Cost {
        wall_s: (m.wall_s * 10.0).round() / 10.0,
        cpu_s: (m.cpu_s * 10.0).round() / 10.0,
        max_rss_mib: m.max_rss_kib / 1024,
        load_average: load,
    })
}

fn read(dir: &Path, f: &str) -> Result<String> {
    let p = dir.join(f);
    std::fs::read_to_string(&p).with_context(|| format!("{} was not written", p.display()))
}

/// Runs the levels on one placement in `work` and returns the score.
pub(crate) fn run_levels(
    root: &Path,
    exe: &Path,
    sc: &Path,
    work: &Path,
    name: &str,
    def: &Path,
    kit: crate::pulp::kit::Kit,
    sclibs: &[PathBuf],
    grid: &RouteGrid,
    threads: u32,
    limits: (u64, u64),
    opts: &RouteOptions,
) -> Result<RouteScore> {
    if opts.level == 0 || opts.level > MAX_LEVEL {
        bail!("--route {}: the levels are 1 to {MAX_LEVEL}", opts.level);
    }
    let envelope = Envelope::parse(&std::fs::read_to_string(root.join(ENVELOPE_FILE))?)?;
    let kept = std::fs::read_to_string(root.join(KEPT_SHARE_FILE))
        .ok()
        .map(|t| KeptTable::parse(&t))
        .transpose()?;
    let mut cost = BTreeMap::new();
    let detailed = opts.level >= 2;
    let d1 = work.join("route-a");
    let c = run_sc(
        exe,
        sc,
        &d1,
        "route-a",
        &level_flow(sclibs, def, grid, true, detailed)?,
        threads,
        detailed.then_some(0),
        limits,
    )?;
    cost.insert(if detailed { "level2" } else { "level1" }.to_owned(), c);
    let viol0 = if detailed {
        let v = read(&d1, VIOLATIONS)?;
        let a = read(&d1, ANATOMY)?;
        Some(super::parse_violations(&v, Some(&a))?)
    } else {
        None
    };
    let viol_n = if opts.level >= 3 {
        let d3 = work.join("route-b");
        let c = run_sc(
            exe,
            sc,
            &d3,
            "route-b",
            &level_flow(sclibs, def, grid, false, true)?,
            threads,
            Some(opts.iterations),
            limits,
        )?;
        cost.insert("level3".to_owned(), c);
        Some((
            opts.iterations,
            super::parse_violations(&read(&d3, VIOLATIONS)?, None)?,
        ))
    } else {
        None
    };
    let insts = if detailed {
        Some(super::parse_instances(&read(&d1, INSTANCES)?)?)
    } else {
        None
    };
    let global = super::parse_tile_map(&read(&d1, GLOBAL_MAP)?)?;
    // The DBU per micron follow from the `GCell` side in both units.
    #[allow(clippy::cast_possible_truncation, reason = "a small whole number")]
    let dbu_per_um = (global.tile_dbu as f64 / grid.tile_um).round() as i64;
    let side_um = global.tile_dbu as f64 / dbu_per_um as f64;
    envelope.check(kit.id(), side_um)?;
    if let Some(k) = &kept {
        k.check(kit.id(), side_um, opts.iterations)?;
    }
    let inp = Inputs {
        rudy: super::parse_rudy_map(&read(&d1, RUDY_MAP)?)?,
        congestion: super::parse_tile_map(&read(&d1, CONGESTION_MAP)?)?,
        estimate: super::parse_tile_map(&read(&d1, ESTIMATE_MAP)?)?,
        global,
        dbu_per_um,
        site_um2: kit.site_um2(),
        viol0,
        viol_n,
        insts,
    };
    let mut s = assemble(&inp, opts, &envelope, kept.as_ref())?;
    s.cost = cost;
    if let Some(log) = opts.place_logs.get(name) {
        let t = std::fs::read_to_string(log).with_context(|| log.display().to_string())?;
        s.passes_ran = Some(t.contains("PLC0412"));
    }
    Ok(s)
}

// ---------------------------------------------------------------------------------------------
// The report.

fn pct(v: f64) -> String {
    format!("{:.1}", v * 100.0)
}

/// The text the command prints for a score.
#[allow(clippy::too_many_lines, reason = "one block of lines per level")]
pub(crate) fn report_text(name: &str, s: &RouteScore) -> String {
    let mut t = String::new();
    let _ = writeln!(
        t,
        "== {name}: level {} on {} x {} GCells of {:.2} um{}",
        s.level,
        s.grid.nx,
        s.grid.ny,
        s.grid.tile_um,
        match s.passes_ran {
            Some(true) => "; routability passes ran: yes",
            Some(false) => "; routability passes ran: no",
            None => "",
        }
    );
    for (id, p) in &s.providers {
        let _ = writeln!(
            t,
            "  {id}: use mean {:.3} p95 {:.3} peak {:.3}; ACE 0.5/1/2/5 {:.3} {:.3} {:.3} {:.3}",
            p.all.mean, p.all.p95, p.all.peak, p.ace[0], p.ace[1], p.ace[2], p.ace[3]
        );
        for l in &p.layers {
            if p.layers.len() > 1 {
                let _ = writeln!(
                    t,
                    "    {:6} mean {:.3} p95 {:.3} peak {:.3}",
                    l.layer, l.mean, l.p95, l.peak
                );
            }
        }
    }
    for (g, gs) in &s.groups {
        let _ = writeln!(
            t,
            "  group {g}: {} GCells, {:.2} pins per site",
            gs.gcells, gs.pins_per_site
        );
        for (w, ws) in [("w117", &gs.w117), ("w3", &gs.w3)] {
            let m = |k: &str| ws.metrics.get(k).copied().unwrap_or_default();
            let _ = writeln!(
                t,
                "    {w}: {} windows; dens {:.2}/{:.2}/{:.2} pins {:.2}/{:.2}/{:.2} rudy {:.2}/{:.2}/{:.2} wire per pin {:.1}/{:.1}/{:.1} use {:.2}/{:.2}/{:.2} (p50/p90/p99)",
                ws.windows,
                m("dens")[0],
                m("dens")[1],
                m("dens")[2],
                m("pins")[0],
                m("pins")[1],
                m("pins")[2],
                m("rudy")[0],
                m("rudy")[1],
                m("rudy")[2],
                m("wpp")[0],
                m("wpp")[1],
                m("wpp")[2],
                m("use15")[0],
                m("use15")[1],
                m("use15")[2],
            );
            let o = &ws.outside_envelope;
            let _ = writeln!(
                t,
                "      above the clean maximum (%): dens {} pins {} rudy {} wire per pin {} use {}; any {}",
                pct(o["dens"]),
                pct(o["pins"]),
                pct(o["rudy"]),
                pct(o["wpp"]),
                pct(o["use15"]),
                pct(o["any"])
            );
            for (p, b) in &ws.bands {
                let _ = writeln!(t, "      bands {p}: {}", band_text(b));
            }
        }
    }
    if let Some(r) = &s.row0 {
        let _ = writeln!(t, "  iteration 0: {} violations", r.violations);
        for (g, gv) in &r.groups {
            let _ = writeln!(t, "    {g}: {} ({:.2}/GCell)", gv.violations, gv.per_gcell);
            for (id, pv) in &gv.by_provider {
                let bands: Vec<String> = pv
                    .bands
                    .iter()
                    .enumerate()
                    .map(|(i, b)| {
                        format!(
                            "{} {} GCells {} viol ({:.2}/GCell)",
                            BAND_NAMES[i],
                            b.gcells,
                            b.violations,
                            if b.gcells > 0 {
                                b.violations as f64 / b.gcells as f64
                            } else {
                                0.0
                            }
                        )
                    })
                    .collect();
                let _ = writeln!(
                    t,
                    "      {id}: Spearman {:.3}, band error {:.3}; {}",
                    pv.spearman,
                    pv.band_error,
                    bands.join("; ")
                );
            }
            if let Some(p) = gv.predicted_residual {
                let _ = writeln!(t, "      predicted residual {p:.0}");
            }
        }
        for c in r.by_class_layer.iter().filter(|c| c.count >= 50) {
            let _ = writeln!(
                t,
                "    {:18} {:5} {:8} touch {}% near {}% power {}% region {}%",
                c.rule,
                c.layer,
                c.count,
                pct(c.touch_pin),
                pct(c.near_pin),
                pct(c.power),
                pct(c.in_region)
            );
        }
        for m in r.masters.iter().take(15) {
            let _ = writeln!(
                t,
                "    {:24} n {:7} region {}% viol {:7} per inst {:.2} obs/exp {:.2}",
                m.master.rsplit("__").next().unwrap_or(&m.master),
                m.instances,
                pct(m.in_region),
                m.violations,
                m.per_instance,
                m.observed_over_expected
            );
        }
    }
    if let Some(r) = &s.repair {
        let _ = writeln!(
            t,
            "  after {} iterations: {} violations",
            r.iterations, r.violations
        );
        for (g, gr) in &r.groups {
            let _ = writeln!(t, "    {g}: {} -> {}", gr.v0, gr.vn);
            for (i, b) in gr.bands.iter().enumerate() {
                let _ = writeln!(
                    t,
                    "      {:8} {:7} GCells  it0 {:8}  it{} {:8}  kept {}%",
                    BAND_NAMES[i],
                    b.gcells,
                    b.v0,
                    r.iterations,
                    b.vn,
                    pct(b.kept)
                );
            }
        }
    }
    for (k, c) in &s.cost {
        let _ = writeln!(
            t,
            "  cost {k}: wall {:.1} s, cpu {:.1} s, peak {} MiB, load {}",
            c.wall_s, c.cpu_s, c.max_rss_mib, c.load_average
        );
    }
    for n in &s.notes {
        let _ = writeln!(t, "  note: {n}");
    }
    t
}

fn band_text(b: &[u64; 5]) -> String {
    b.iter()
        .enumerate()
        .map(|(i, n)| format!("{} {n}", BAND_NAMES[i]))
        .collect::<Vec<_>>()
        .join(", ")
}

/// A digest of a score without its cost (times, loads, memory), for the comparison of runs at
/// other thread counts.
pub(crate) fn digest(s: &RouteScore) -> Result<String> {
    let mut c = s.clone();
    c.cost.clear();
    Ok(sha256_hex(serde_json::to_string(&c)?.as_bytes()))
}
