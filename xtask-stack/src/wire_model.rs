//! `cargo xtask wire-model`: the judgement of the expected wire capacitance of a global route
//! (`sc_route::wire_model`) against the extraction of the routed design.
//!
//! The command reads the checkpoint of a design right after its first detailed route (the
//! global route it was made from is stored in it), extracts it with the rules file
//! (`sc_extract`) and builds the model from the stored global route, the tracks of the grid and
//! the same rules file. No value of the model is fitted on the design. It prints, per net
//! class, the bias (sum over sum), the rms error in fF and the 10th and 90th percentile of the
//! ratio to the extraction for:
//!
//! - `est`: the estimate of the timer today (a SPEF written from the same checkpoint; optional);
//! - `model`: the model on the global route, with the pin access wires (the distance across the wire of the net that crosses the tile of the pin, else to the tile centre);
//! - `centre`: as `model` with every pin access wire the Manhattan distance to the centre of its tile;
//! - `alt`: the wires of the global route only (`gr`) for a net that has a stored wire, and the
//!   half-perimeter of the pins (`model`) for a net with none: no pin access wire on top of a wire;
//! - `gr`: the model on the wires of the global route only, no access wire;
//! - `det`: the model on the layers and the lengths of the detailed route (the wire box of
//!   the extraction, centre line plus width), with the spacing of the model of the tile of each
//!   piece: it isolates the spacing;
//! - `len`: the length of the global route times the mean rate of the extraction over the
//!   whole design: it isolates the length (a diagnostic, it reads the extraction).
//!
//! The classes are the length of the detailed route, the layer with most detailed length and
//! the share of the tracks that are occupied where the net runs (thirds). With `--out` the
//! per-net table is written for the comparison of the timing. With `--threads` the model is
//! timed at each thread count. Not part of CI.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::time::Instant;

use anyhow::{Context, Result, anyhow, bail};
use clap::Args;
use sc_core::id::{LayerId, NetId, PinId};
use sc_db::library::model::{Direction, LayerKind};
use sc_grid::rates::{LayerOcc, LayerRate, RateField};
use sc_rcx_rules::{Expect, MetalGeom};
use sc_route::groute::{GROUTE, Groute};
use sc_route::wire_model::{NetRc, net_rcs, occupancy};

/// The options of the command.
#[derive(Args, Debug)]
pub struct Options {
    /// The checkpoint of the routed design before the extraction (`droute.sckpt`).
    #[arg(long)]
    pub checkpoint: PathBuf,
    /// The `OpenRCX` rules file.
    #[arg(long)]
    pub rules: PathBuf,
    /// The SPEF of the estimate of the timer, written from the same checkpoint.
    #[arg(long)]
    pub estimate: Option<PathBuf>,
    /// The per-net table to write.
    #[arg(long)]
    pub out: Option<PathBuf>,
    /// The thread counts of the timing of the model.
    #[arg(long, value_delimiter = ',', default_value = "8")]
    pub threads: Vec<usize>,
}

struct Pin {
    i: usize,
    j: usize,
    dx: f64,
    dy: f64,
    x: i64,
    y: i64,
}

type Class = (String, Box<dyn Fn(&Row) -> bool>);
type Arm = (&'static str, fn(&Row) -> Option<f64>);

/// The values of one net.
#[derive(Clone, Debug, Default)]
struct Row {
    name: String,
    ext: f64,
    ext_r: f64,
    est: Option<f64>,
    model: f64,
    centre: f64,
    alt: f64,
    model_r: f64,
    gr: f64,
    det: f64,
    len: f64,
    det_um: f64,
    gr_um: f64,
    layer: usize,
    fill: f64,
}

/// kiB of `key` in `/proc/self/status`.
fn status_kib(key: &str) -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|t| {
            t.lines()
                .find_map(|l| l.strip_prefix(key))
                .and_then(|v| v.split_whitespace().next().and_then(|v| v.parse().ok()))
        })
        .unwrap_or(0)
}

/// User plus system CPU seconds of this process.
fn cpu_seconds() -> f64 {
    let Ok(t) = std::fs::read_to_string("/proc/self/stat") else {
        return 0.0;
    };
    let after = t.rsplit(')').next().unwrap_or("");
    let f: Vec<&str> = after.split_whitespace().collect();
    let tick = |i: usize| f.get(i).and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0);
    (tick(11) + tick(12)) / 100.0
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return f64::NAN;
    }
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "an index into a list"
    )]
    let i = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[i]
}

/// Bias, rms and the 10th and 90th percentile of the ratio of `(model, reference)` pairs.
fn stats(pairs: &[(f64, f64)]) -> String {
    let (sm, sr): (f64, f64) = pairs.iter().fold((0.0, 0.0), |a, p| (a.0 + p.0, a.1 + p.1));
    if pairs.is_empty() || sr <= 0.0 {
        return "      -".to_owned();
    }
    #[allow(clippy::cast_precision_loss, reason = "a count")]
    let n = pairs.len() as f64;
    let rms = (pairs.iter().map(|p| (p.0 - p.1).powi(2)).sum::<f64>() / n).sqrt();
    let mut ratio: Vec<f64> = pairs
        .iter()
        .filter(|p| p.1 > 0.0)
        .map(|p| p.0 / p.1)
        .collect();
    ratio.sort_by(f64::total_cmp);
    format!(
        "{:6.3} {:5.2} {:5.2}-{:4.2}",
        sm / sr,
        rms,
        percentile(&ratio, 0.1),
        percentile(&ratio, 0.9)
    )
}

fn key_of(name: &str, bit: Option<i32>) -> String {
    let n = name.replace('\\', "");
    match bit {
        Some(b) => format!("{n}[{b}]"),
        None => n,
    }
}

/// Runs the command.
///
/// # Errors
/// An unreadable file, a checkpoint without a global route, a library the rules do not fit.
#[allow(
    clippy::too_many_lines,
    clippy::many_single_char_names,
    clippy::similar_names,
    clippy::disallowed_methods,
    reason = "load, extract, model, arms, tables in order; short names for the design, a layer, a tile, a net; wall time is what the command measures"
)]
pub fn run(o: &Options) -> Result<()> {
    let scratch = tempfile::tempdir()?;
    let t0 = Instant::now();
    let (db, _) = sc_db::checkpoint::read(
        &o.checkpoint,
        scratch.path(),
        &sc_app::sections::section_registry(),
    )
    .map_err(|e| anyhow!("{e}"))?;
    let snap = db.snapshot();
    let d = &snap.design;
    println!(
        "checkpoint {} loaded in {:.1} s, peak {} MiB",
        o.checkpoint.display(),
        t0.elapsed().as_secs_f64(),
        status_kib("VmHWM:") / 1024
    );
    let bytes = std::fs::read(&o.rules)?;
    let (rules, _) = sc_rcx_rules::read(&bytes, &o.rules.display().to_string())
        .map_err(|e| anyhow!("rules: {e:?}"))?;
    let libs = d.libs.as_ref().context("no library")?;
    let lib_layers = libs.layers();
    // Metal numbers from the bottom: the routing layers of the library in order.
    let mut metal_of_layer: Vec<Option<u8>> = Vec::new();
    let mut next = 1_u8;
    for l in lib_layers {
        if l.kind == LayerKind::Routing {
            metal_of_layer.push(Some(next));
            next += 1;
        } else {
            metal_of_layer.push(None);
        }
    }
    if usize::from(next - 1) != usize::from(rules.layer_count) {
        bail!(
            "the library has {} routing layers and the rules {} metals",
            next - 1,
            rules.layer_count
        );
    }
    let metal_of = |l: LayerId| metal_of_layer.get(l.index()).copied().flatten();
    let job = sc_kernel::Job::default();

    // The extraction.
    let t = Instant::now();
    let ((nets, _), _) = sc_extract::extract_terms(&snap, &rules, &metal_of, &job)
        .map_err(|e| anyhow!("{}", e.message))?;
    println!("extraction {:.1} s", t.elapsed().as_secs_f64());
    let n_nets = d.nets.len() as usize;
    let mut ext: Vec<Option<(f64, f64)>> = vec![None; n_nets];
    for (net, rc) in &nets {
        ext[net.index()] = Some((
            rc.gnd.iter().sum(),
            rc.res.iter().map(|r| r.2).sum(),
        ));
    }

    // The model.
    let g = d
        .ext::<Groute>(&GROUTE)
        .context("the checkpoint has no global route")?;
    let inputs = g
        .grid
        .capacity
        .as_ref()
        .context("the global route has no capacity inputs (read from guides)")?;
    let sc_app::route_map::TrackMaps {
        free,
        nominal,
        supply,
    } = sc_app::route_map::physical_tracks_of(&snap, g, inputs, &job)
        .map_err(|e| anyhow!("{}", e.message))?;
    let geoms: Vec<MetalGeom> = lib_layers
        .iter()
        .filter(|l| l.kind == LayerKind::Routing)
        .map(|l| {
            let horizontal = l.direction == Some(Direction::Horizontal);
            let pitch = if horizontal { l.pitch.y } else { l.pitch.x };
            MetalGeom {
                width_um: f64::from(l.width) / 1000.0,
                pitch_um: f64::from(pitch) / 1000.0,
                horizontal,
            }
        })
        .collect();
    let expect = Expect::new(&rules, &geoms);
    // The layers of the route: library position, metal, resistance, via stack up.
    let positions: Vec<usize> = g
        .grid
        .layers
        .iter()
        .map(|gl| {
            lib_layers
                .iter()
                .position(|l| l.name == gl.name)
                .with_context(|| format!("layer {} of the route is not in the library", gl.name))
        })
        .collect::<Result<_>>()?;
    let layers: Vec<LayerRate> = positions
        .iter()
        .enumerate()
        .map(|(i, &p)| {
            let metal = usize::from(metal_of_layer[p].unwrap_or(1));
            let via_up = positions.get(i + 1).map_or(0.0, |&q| {
                lib_layers[p + 1..q]
                    .iter()
                    .filter(|l| l.kind == LayerKind::Cut)
                    .filter_map(|l| l.via_r_kohm)
                    .sum()
            });
            LayerRate {
                metal,
                r_kohm_per_um: expect
                    .res_per_um(metal)
                    .or(lib_layers[p].r_kohm_per_um)
                    .unwrap_or(0.0),
                via_up_kohm: via_up,
            }
        })
        .collect();
    let rg = g.route_grid(None).map_err(|e| anyhow!("{}", e.message))?;
    let demand = g.demand(&rg).map_err(|e| anyhow!("{}", e.message))?;
    let occ: Vec<LayerOcc> =
        occupancy(g, &demand, &free, &nominal, &supply).map_err(|e| anyhow!("{}", e.message))?;
    let grid = free.grid().clone();

    // The pin access wires. A pin reaches the wires of its net in its tile: the distance across
    // the wire when a wire of the net crosses the tile (`line`), else the Manhattan distance to
    // the centre of the tile. `centre` is the Manhattan distance to the centre always.
    let mut pins_of: Vec<Vec<Pin>> = (0..n_nets).map(|_| Vec::new()).collect();
    let [ax, ay] = grid.axis();
    for i in 0..d.pins.len() {
        if !*d.pins.alive.get(i) {
            continue;
        }
        let Some(net) = d.pins.net.get(i) else { continue };
        if net.index() >= n_nets {
            continue;
        }
        let Ok(p) = d.pin_point(PinId::new(i)) else {
            continue;
        };
        let (cx, cy) = (ax.at(i64::from(p.x)), ay.at(i64::from(p.y)));
        let mid = |a: &sc_grid::tiles::Axis, c: usize| a.start(c) + a.len(c) / 2;
        #[allow(clippy::cast_precision_loss, reason = "a length in DBU")]
        let (dx, dy) = (
            (i64::from(p.x) - mid(ax, cx)).abs() as f64 / 1000.0,
            (i64::from(p.y) - mid(ay, cy)).abs() as f64 / 1000.0,
        );
        pins_of[net.index()].push(Pin {
            i: cx,
            j: cy,
            dx,
            dy,
            x: i64::from(p.x),
            y: i64::from(p.y),
        });
    }
    let mut route_of: Vec<Option<usize>> = vec![None; n_nets];
    for (k, r) in g.routes().enumerate() {
        route_of[r.net as usize] = Some(k);
    }
    let routes: Vec<sc_route::groute::NetRoute<'_>> = g.routes().collect();
    let horizontal: Vec<bool> = g.grid.layers.iter().map(|l| l.horizontal).collect();
    let access_with = |line: bool, net: u32, out: &mut Vec<(usize, f64)>| {
        // A net with no stored wire (all its pins in one tile): the half-perimeter of its pins,
        // the length of the least tree of two or three pins, once, in the tile of its first pin.
        if line && route_of[net as usize].is_none_or(|k| routes[k].wires.is_empty()) {
            let ps = &pins_of[net as usize];
            if let Some(f) = ps.first() {
                let (x0, x1) = (ps.iter().map(|p| p.x).min(), ps.iter().map(|p| p.x).max());
                let (y0, y1) = (ps.iter().map(|p| p.y).min(), ps.iter().map(|p| p.y).max());
                if let (Some(x0), Some(x1), Some(y0), Some(y1)) = (x0, x1, y0, y1) {
                    #[allow(clippy::cast_precision_loss, reason = "a length in DBU")]
                    let um = ((x1 - x0) + (y1 - y0)) as f64 / 1000.0;
                    out.push((grid.index(f.i, f.j), um));
                }
            }
            return;
        }
        for p in &pins_of[net as usize] {
            let mut best: Option<f64> = None;
            if line && let Some(k) = route_of[net as usize] {
                for &(l, ln, a, b) in routes[k].wires {
                    let (ln, a, b) = (usize::from(ln), usize::from(a), usize::from(b));
                    let hit = if horizontal[usize::from(l)] {
                        (ln == p.j && a <= p.i && p.i <= b).then_some(p.dy)
                    } else {
                        (ln == p.i && a <= p.j && p.j <= b).then_some(p.dx)
                    };
                    if let Some(v) = hit {
                        best = Some(best.map_or(v, |x: f64| x.min(v)));
                    }
                }
            }
            out.push((grid.index(p.i, p.j), best.unwrap_or(p.dx + p.dy)));
        }
    };
    let access = |net: u32, out: &mut Vec<(usize, f64)>| access_with(true, net, out);
    let access_centre = |net: u32, out: &mut Vec<(usize, f64)>| access_with(false, net, out);
    let no_access = |_: u32, _: &mut Vec<(usize, f64)>| {};

    // Timing of the model at each thread count.
    let mut model: Vec<NetRc> = Vec::new();
    let mut field = None;
    for &threads in &o.threads {
        let mut best = f64::MAX;
        let mut cpu = 0.0;
        for _ in 0..3 {
            let c0 = cpu_seconds();
            let t = Instant::now();
            let (f, m) = sc_kernel::pool::run_at(threads, || {
                let f = RateField::build(&grid, &expect, &layers, &occ);
                let m = net_rcs(g, &rg, &f, &access).map_err(|e| anyhow!("{}", e.message));
                m.map(|m| (f, m))
            })
            .map_err(|e| anyhow!("{}", e.message))??;
            let w = t.elapsed().as_secs_f64();
            if w < best {
                best = w;
                cpu = cpu_seconds() - c0;
            }
            model = m;
            field = Some(f);
        }
        println!(
            "model at {threads} threads: wall {best:.3} s, cpu {cpu:.3} s, peak {} MiB, {} tiles x {} layers, {} nets",
            status_kib("VmHWM:") / 1024,
            grid.len(),
            layers.len(),
            model.len()
        );
    }
    let field = field.context("no thread count given")?;
    let centre = net_rcs(g, &rg, &field, &access_centre).map_err(|e| anyhow!("{}", e.message))?;
    let gr_only = net_rcs(g, &rg, &field, &no_access).map_err(|e| anyhow!("{}", e.message))?;

    // The detailed route on the same field: per net and layer the wire box, per tile.
    let by_layer = d.segs_by_layer();
    let mut det: Vec<f64> = vec![0.0; n_nets];
    let mut det_len: Vec<Vec<f64>> = vec![vec![0.0; layers.len()]; n_nets];
    let mut fill_sum: Vec<f64> = vec![0.0; n_nets];
    let mut total_det = 0.0;
    for (slot, &layer) in by_layer.layers.iter().enumerate() {
        let Some(lib_pos) = Some(layer.index()) else { continue };
        if lib_layers.get(lib_pos).map(|l| l.kind) != Some(LayerKind::Routing) {
            continue;
        }
        let gl = positions.iter().position(|&p| p == lib_pos).unwrap_or(0);
        for &s in by_layer.segs.row(slot) {
            let r = s.raw();
            if *d.segs.kind.get(r) != sc_db::RouteKind::Regular {
                continue;
            }
            let net = *d.segs.net.get(r);
            let (a, b) = (*d.segs.a.get(r), *d.segs.b.get(r));
            let width = i64::from(*d.segs.width.get(r));
            let horiz = a.y == b.y;
            // Pieces per tile along the centre line, the box adding the width at the ends.
            let (lo, hi, across) = if horiz {
                (i64::from(a.x.min(b.x)), i64::from(a.x.max(b.x)), i64::from(a.y))
            } else {
                (i64::from(a.y.min(b.y)), i64::from(a.y.max(b.y)), i64::from(a.x))
            };
            let (along_axis, across_axis) = if horiz { (ax, ay) } else { (ay, ax) };
            let (i0, i1) = (along_axis.at(lo), along_axis.at(hi));
            let j = across_axis.at(across);
            for i in i0..=i1 {
                let (s0, s1) = (
                    along_axis.start(i).max(lo),
                    (along_axis.start(i) + along_axis.len(i)).min(hi),
                );
                let mut len = (s1 - s0).max(0);
                if i == i0 {
                    len += width / 2;
                }
                if i == i1 {
                    len += width - width / 2;
                }
                if len == 0 {
                    continue;
                }
                let tile = if horiz { grid.index(i, j) } else { grid.index(j, i) };
                #[allow(clippy::cast_precision_loss, reason = "a length in DBU")]
                let um = len as f64 / 1000.0;
                #[allow(clippy::cast_possible_truncation, reason = "below MAX_TILES")]
                let c = field.c_per_um(gl, tile as u32);
                det[net.index()] += um * c;
                det_len[net.index()][gl] += um;
                let o = &occ[gl];
                let n = f64::from(o.tracks[tile]).max(1.0);
                fill_sum[net.index()] += um * ((f64::from(o.signal[tile]) + f64::from(o.supply[tile])) / n).min(1.0);
                total_det += um;
            }
        }
    }
    // The mean rate of the extraction over the nets that have a route.
    let (mut sum_ext, mut sum_gr) = (0.0, 0.0);
    for m in &gr_only {
        if let Some((c, _)) = ext[m.net as usize] {
            sum_ext += c;
            sum_gr += m.len_um.iter().sum::<f64>();
        }
    }
    let mean_rate = if sum_gr > 0.0 { sum_ext / sum_gr } else { 0.0 };
    println!(
        "detailed route {total_det:.0} um on the routed nets; global route {sum_gr:.0} um; extraction {sum_ext:.0} fF; mean rate {mean_rate:.4} fF/um"
    );

    // The estimate of the timer.
    let mut est: BTreeMap<String, f64> = BTreeMap::new();
    if let Some(p) = &o.estimate {
        let data = std::fs::read(p)?;
        let (spef, _) =
            sc_spef::read(&data, &p.display().to_string()).map_err(|e| anyhow!("{}", e[0].message))?;
        for n in &spef.nets {
            est.insert(key_of(&n.name, n.bit), n.caps.iter().map(|c| c.ff).sum());
        }
    }

    // The rows.
    let mut rows: Vec<Row> = Vec::new();
    for (idx, (m, gr)) in model.iter().zip(&gr_only).enumerate() {
        let i = m.net as usize;
        let Some((c, r)) = ext[i] else { continue };
        let net = NetId::new(m.net);
        let name = {
            let n = d.net_name(net).to_string();
            key_of(&n, d.nets.bit_of(net))
        };
        let dl = &det_len[i];
        let det_um: f64 = dl.iter().sum();
        let layer = dl
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .map_or(0, |x| x.0);
        let gr_um: f64 = gr.len_um.iter().sum();
        rows.push(Row {
            est: est.get(&name).copied(),
            name,
            ext: c,
            ext_r: r,
            model: m.c_ff,
            centre: centre[idx].c_ff,
            alt: if gr_um > 0.0 { gr.c_ff } else { m.c_ff },
            model_r: m.r_kohm,
            gr: gr.c_ff,
            det: det[i],
            len: gr_um * mean_rate,
            det_um,
            gr_um,
            layer,
            fill: if det_um > 0.0 { fill_sum[i] / det_um } else { 0.0 },
        });
    }
    println!("{} nets with a route and an extraction", rows.len());

    // The tables.
    let mut classes: Vec<Class> = vec![("all".into(), Box::new(|_| true))];
    for (lo, hi) in [(0.0, 10.0), (10.0, 30.0), (30.0, 100.0), (100.0, f64::INFINITY)] {
        let label = if hi.is_finite() {
            format!("detailed length {lo}-{hi} um")
        } else {
            format!("detailed length {lo}+ um")
        };
        classes.push((label, Box::new(move |r: &Row| r.det_um >= lo && r.det_um < hi)));
    }
    for l in 0..layers.len() {
        let name = lib_layers[positions[l]].name.clone();
        classes.push((
            format!("dominant layer {name}"),
            Box::new(move |r: &Row| r.layer == l && r.det_um > 0.0),
        ));
    }
    let mut fills: Vec<f64> = rows.iter().map(|r| r.fill).collect();
    fills.sort_by(f64::total_cmp);
    let (f1, f2) = (percentile(&fills, 1.0 / 3.0), percentile(&fills, 2.0 / 3.0));
    for (k, (lo, hi)) in [
        (f64::NEG_INFINITY, f1),
        (f1, f2),
        (f2, f64::INFINITY),
    ]
    .into_iter()
    .enumerate()
    {
        classes.push((
            format!("fill third {} (below {f1:.2}, {f2:.2})", k + 1),
            Box::new(move |r: &Row| r.fill >= lo && (r.fill < hi || (hi == f64::INFINITY))),
        ));
    }
    let arms: [Arm; 7] = [
        ("est", |r| r.est),
        ("model", |r| Some(r.model)),
        ("centre", |r| Some(r.centre)),
        ("alt", |r| Some(r.alt)),
        ("gr", |r| Some(r.gr)),
        ("det", |r| Some(r.det)),
        ("len", |r| Some(r.len)),
    ];
    let mut text = String::new();
    let _ = write!(text, "{:<34}{:>6}", "class", "nets");
    for (n, _) in &arms {
        let _ = write!(text, "  {n:<20}");
    }
    text.push('\n');
    let _ = writeln!(text, "{:<34}{:>6}  (each arm: bias rms_fF p10-p90 of the ratio to the extraction)", "", "");
    for (name, f) in &classes {
        let sel: Vec<&Row> = rows.iter().filter(|r| f(r)).collect();
        let _ = write!(text, "{name:<34}{:>6}", sel.len());
        for (_, a) in &arms {
            let pairs: Vec<(f64, f64)> = sel.iter().filter_map(|r| a(r).map(|v| (v, r.ext))).collect();
            let _ = write!(text, "  {:<20}", stats(&pairs));
        }
        text.push('\n');
    }
    // The resistance.
    let rp: Vec<(f64, f64)> = rows.iter().map(|r| (r.model_r, r.ext_r)).collect();
    let _ = writeln!(text, "\nresistance (sum of the pieces, kOhm), model against extraction: {}", stats(&rp));
    print!("{text}");

    if let Some(p) = &o.out {
        let mut t = String::from("net\text_c\text_r\test_c\tmodel_c\tmodel_r\talt_c\tgr_c\tdet_c\tlen_c\tdet_um\tgr_um\tlayer\tfill\n");
        for r in &rows {
            let _ = writeln!(
                t,
                "{}\t{:.6}\t{:.6}\t{}\t{:.6}\t{:.6}\t{:.6}\t{:.6}\t{:.6}\t{:.6}\t{:.3}\t{:.3}\t{}\t{:.4}",
                r.name,
                r.ext,
                r.ext_r,
                r.est.map_or("nan".into(), |v| format!("{v:.6}")),
                r.model,
                r.model_r,
                r.alt,
                r.gr,
                r.det,
                r.len,
                r.det_um,
                r.gr_um,
                r.layer,
                r.fill
            );
        }
        std::fs::write(p, t)?;
    }
    Ok(())
}
