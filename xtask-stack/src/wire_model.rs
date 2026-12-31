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
//! - `model`: the model on the global route with the real pins (`sc_route::wire_geom`: the ends of the runs at the pins and the runs they join, a Steiner tree for a net with no stored wire);
//! - `gr`: the model on the wires of the global route between `GCell` centres, no pins;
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
use sc_rcx_rules::{Expect, Fill, MetalGeom};
use sc_route::groute::{GROUTE, Groute};
use sc_route::wire_geom::net_rcs_pins;
use sc_route::wire_model::{NetRc, net_rcs, occupancy};

/// The classes of fill of the terms comparison: outside the route, then four ranges of the
/// neighbour occupancy.
const CLASSES: usize = 5;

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
    /// Also compare the capacitance by table group, the context and the neighbour distance
    /// with those of the extraction (probe of `sc_extract`), by metal and fill class.
    #[arg(long)]
    pub terms: bool,
    /// The thread counts of the timing of the model.
    #[arg(long, value_delimiter = ',', default_value = "8")]
    pub threads: Vec<usize>,
}

/// The terms, the context law and the neighbour law of a layer in a tile.
type TileLaws = (sc_rcx_rules::TermSums, [f64; 4], Vec<f64>);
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
    model_r: f64,
    gr: f64,
    det: f64,
    len: f64,
    det_um: f64,
    gr_um: f64,
    model_um: f64,
    ext_diag: f64,
    det_diag: f64,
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
    clippy::needless_range_loop,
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
    let want_terms = o.terms;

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
                via_down_kohm: if i == 0 {
                    lib_layers[..p]
                        .iter()
                        .rev()
                        .take_while(|l| l.kind != LayerKind::Routing)
                        .filter(|l| l.kind == LayerKind::Cut)
                        .filter_map(|l| l.via_r_kohm)
                        .sum()
                } else {
                    0.0
                },
                width_um: expect.geom(metal).map_or(0.0, |g| g.width_um),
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
    let laws = sc_route::wire_model::run_laws(g, &rg);
    let n_nets = d.nets.len() as usize;

    // The extraction, with a probe of its geometry when the terms are asked for.
    let t = Instant::now();
    let tile_of = |x: i64, y: i64| -> usize {
        let [ax, ay] = grid.axis();
        grid.index(ax.at(x), ay.at(y))
    };
    // The neighbour occupancy of a wire on a layer of the route in a tile.
    let occupancy_p = |gl: usize, tile: usize| -> f64 {
        let o = &occ[gl];
        let n = f64::from(o.tracks[tile]);
        let others = f64::from(o.supply[tile]) + (f64::from(o.signal[tile]) - 1.0).max(0.0);
        if n > 1.0 {
            (others / (n - 1.0)).clamp(0.0, 1.0)
        } else {
            1.0
        }
    };
    let class_of = |metal: u8, x: i64, y: i64| -> usize {
        let Some(gl) = layers.iter().position(|l| l.metal == usize::from(metal)) else {
            return 0;
        };
        let p = occupancy_p(gl, tile_of(x, y));
        1 + usize::from(p >= 0.3) + usize::from(p >= 0.6) + usize::from(p >= 0.85)
    };
    let probe = o
        .terms
        .then(|| sc_extract::probe::Probe::new(CLASSES, &class_of));
    let ((nets, _), ext_group_terms) =
        sc_extract::extract_probed(&snap, &rules, &metal_of, &job, probe.as_ref())
            .map_err(|e| anyhow!("{}", e.message))?;
    let ext_terms: Vec<sc_extract::probe::ClassSums> = probe
        .map(sc_extract::probe::Probe::into_sums)
        .unwrap_or_default();
    println!("extraction {:.1} s", t.elapsed().as_secs_f64());
    let mut ext: Vec<Option<(f64, f64)>> = vec![None; n_nets];
    for (net, rc) in &nets {
        ext[net.index()] = Some((rc.gnd.iter().sum(), rc.res.iter().map(|r| r.2).sum()));
    }

    // The pins of every net in DBU: cell pins and ports.
    let mut pins_of: Vec<Vec<(i64, i64)>> = vec![Vec::new(); n_nets];
    for i in 0..d.pins.len() {
        if !*d.pins.alive.get(i) {
            continue;
        }
        let Some(net) = d.pins.net.get(i) else {
            continue;
        };
        if net.index() >= n_nets {
            continue;
        }
        if let Ok(p) = d.pin_point(PinId::new(i)) {
            pins_of[net.index()].push((i64::from(p.x), i64::from(p.y)));
        }
    }
    for i in 0..d.io_pins.len() {
        if !*d.io_pins.alive.get(i) {
            continue;
        }
        let Some(net) = d.ports.net_of(*d.io_pins.port.get(i)) else {
            continue;
        };
        if net.index() >= n_nets {
            continue;
        }
        if let Ok(p) = d.port_point_in(*d.io_pins.port.get(i), &[i]) {
            pins_of[net.index()].push((i64::from(p.x), i64::from(p.y)));
        }
    }
    if let Ok(name) = std::env::var("WIRE_DEBUG") {
        for r in g.routes() {
            let nm = d.net_name(NetId::new(r.net)).to_string();
            let nm = key_of(&nm, d.nets.bit_of(NetId::new(r.net)));
            if nm == name {
                eprintln!("net {nm} row {}", r.net);
                eprintln!("wires {:?}", r.wires);
                eprintln!("vias {:?}", r.vias);
                eprintln!("route pins {:?}", r.pins);
                eprintln!("pins {:?}", pins_of[r.net as usize]);
            }
        }
    }
    let pins_fn =
        |net: u32, out: &mut Vec<(i64, i64)>| out.extend_from_slice(&pins_of[net as usize]);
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
                let f = RateField::build(&grid, &expect, &layers, &occ, &laws);
                let m = net_rcs_pins(g, &rg, &f, &pins_fn).map_err(|e| anyhow!("{}", e.message));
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
    let gr_only = net_rcs(g, &rg, &field, &no_access).map_err(|e| anyhow!("{}", e.message))?;

    // The detailed route on the same field: per net and layer the wire box, per tile.
    let [ax, ay] = grid.axis();
    let by_layer = d.segs_by_layer();
    let mut model_sums: Vec<sc_extract::probe::ClassSums> =
        vec![sc_extract::probe::ClassSums::default(); CLASSES];
    let mut model_diag = 0.0;
    // The capacitance of the wire terms by metal for the model's laws and the extraction's:
    // [model shares and distances, extraction shares, extraction distances, both].
    let mut variants = vec![[0.0_f64; 4]; sc_extract::probe::METALS];
    let mut cache: std::collections::HashMap<(usize, usize), TileLaws> =
        std::collections::HashMap::new();
    let tile_fills = |tile: usize| -> Vec<Fill> {
        let mut fills = vec![Fill::default(); expect.metal_count()];
        for (j, lr) in layers.iter().enumerate() {
            let oc = &occ[j];
            let n = f64::from(oc.tracks[tile]).max(1.0);
            if let Some(f) = fills.get_mut(lr.metal - 1) {
                *f = Fill {
                    signal: (f64::from(oc.signal[tile]) / n).clamp(0.0, 1.0),
                    supply: (f64::from(oc.supply[tile]) / n).clamp(0.0, 1.0),
                };
            }
        }
        fills
    };
    let mut det: Vec<f64> = vec![0.0; n_nets];
    let mut det_len: Vec<Vec<f64>> = vec![vec![0.0; layers.len()]; n_nets];
    let mut fill_sum: Vec<f64> = vec![0.0; n_nets];
    let mut det_diag: Vec<f64> = vec![0.0; n_nets];
    let mut total_det = 0.0;
    let mut seg_count = vec![0.0_f64; layers.len()];
    let mut seg_centre = vec![0.0_f64; layers.len()];
    let mut seg_zero = vec![0.0_f64; layers.len()];
    for (slot, &layer) in by_layer.layers.iter().enumerate() {
        let Some(lib_pos) = Some(layer.index()) else {
            continue;
        };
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
            if want_terms {
                #[allow(clippy::cast_precision_loss, reason = "a length in DBU")]
                let cl = (i64::from(a.x - b.x).abs() + i64::from(a.y - b.y).abs()) as f64 / 1000.0;
                seg_centre[gl] += cl;
                if cl == 0.0 {
                    seg_zero[gl] += 1.0;
                }
            }
            // Pieces per tile along the centre line, the box adding the width at the ends.
            let (lo, hi, across) = if horiz {
                (
                    i64::from(a.x.min(b.x)),
                    i64::from(a.x.max(b.x)),
                    i64::from(a.y),
                )
            } else {
                (
                    i64::from(a.y.min(b.y)),
                    i64::from(a.y.max(b.y)),
                    i64::from(a.x),
                )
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
                let tile = if horiz {
                    grid.index(i, j)
                } else {
                    grid.index(j, i)
                };
                #[allow(clippy::cast_precision_loss, reason = "a length in DBU")]
                let um = len as f64 / 1000.0;
                #[allow(clippy::cast_possible_truncation, reason = "below MAX_TILES")]
                let c = field.c_per_um(gl, tile as u32);
                det[net.index()] += um * c;
                det_len[net.index()][gl] += um;
                let o = &occ[gl];
                let n = f64::from(o.tracks[tile]).max(1.0);
                fill_sum[net.index()] +=
                    um * ((f64::from(o.signal[tile]) + f64::from(o.supply[tile])) / n).min(1.0);
                total_det += um;
                if want_terms && i == i0 {
                    seg_count[gl] += 1.0;
                }
                if want_terms {
                    let metal = layers[gl].metal;
                    let pn = occupancy_p(gl, tile);
                    let (ts, law, nl) = cache.entry((gl, tile)).or_insert_with(|| {
                        let fills = tile_fills(tile);
                        (
                            expect.terms(metal, pn, &fills),
                            expect.context_law(metal, &fills),
                            expect.neighbour_law(pn),
                        )
                    });
                    let cls = 1
                        + usize::from(pn >= 0.3)
                        + usize::from(pn >= 0.6)
                        + usize::from(pn >= 0.85);
                    let m = metal - 1;
                    for g in 0..4 {
                        model_sums[cls].length[m][g] += um * law[g];
                    }
                    for g in 0..sc_rcx_rules::GROUPS {
                        model_sums[cls].cap[m][g][0] += um * ts.fringe[g];
                        model_sums[cls].cap[m][g][1] += um * ts.coupling[g];
                    }
                    model_diag += um * ts.fringe[sc_rcx_rules::GROUPS - 1];
                    det_diag[net.index()] += um * ts.fringe[sc_rcx_rules::GROUPS - 1];
                    {
                        let fills = tile_fills(tile);
                        let (re, w_real) = real_laws(&ext_terms, cls, m);
                        let model_w = &nl[..];
                        let mut w_model = vec![0.0; 11];
                        for (k, w) in model_w.iter().enumerate() {
                            let slot = if k == model_w.len() - 1 { 10 } else { k };
                            w_model[slot] += w;
                        }
                        let rm = expect.group_rates(metal, &fills, &w_model);
                        let rr = expect.group_rates(metal, &fills, &w_real);
                        let dot =
                            |sh: &[f64; 4], r: &[f64; 4]| (0..4).map(|g| sh[g] * r[g]).sum::<f64>();
                        variants[m][0] += um * dot(law, &rm);
                        variants[m][1] += um * dot(&re, &rm);
                        variants[m][2] += um * dot(law, &rr);
                        variants[m][3] += um * dot(&re, &rr);
                    }
                    let last = nl.len() - 1;
                    for (k, w) in nl.iter().enumerate() {
                        let slot = if k == last { 0 } else { k + 1 };
                        model_sums[cls].side[m][slot] += 2.0 * um * w;
                    }
                }
            }
        }
    }
    if want_terms {
        for (l, lr) in layers.iter().enumerate() {
            println!(
                "layer {} wire segments {:8.0} (zero length {:8.0}), centre line {:10.0} um, width {:.2} um: the overhang of the wire boxes is {:10.0} um",
                lib_layers[positions[l]].name,
                seg_count[l],
                seg_zero[l],
                seg_centre[l],
                lr.width_um,
                seg_count[l] * lr.width_um
            );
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

    if want_terms {
        print_resistance(&nets, &model, &layers, lib_layers, &positions);
        print_terms(
            &ext_terms,
            &model_sums,
            &ext_group_terms,
            model_diag,
            &variants,
        );
    }

    // The estimate of the timer.
    let mut est: BTreeMap<String, f64> = BTreeMap::new();
    if let Some(p) = &o.estimate {
        let data = std::fs::read(p)?;
        let (spef, _) = sc_spef::read(&data, &p.display().to_string())
            .map_err(|e| anyhow!("{}", e[0].message))?;
        for n in &spef.nets {
            est.insert(key_of(&n.name, n.bit), n.caps.iter().map(|c| c.ff).sum());
        }
    }

    let mut ext_diag = vec![0.0_f64; n_nets];
    for (net, t) in &ext_group_terms {
        ext_diag[net.index()] = t.fringe[4];
    }
    // The rows.
    let mut rows: Vec<Row> = Vec::new();
    for (m, gr) in model.iter().zip(&gr_only) {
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
            model_r: m.r_kohm,
            gr: gr.c_ff,
            det: det[i],
            len: gr_um * mean_rate,
            det_um,
            gr_um,
            model_um: m.len_um.iter().sum(),
            ext_diag: ext_diag[i],
            det_diag: det_diag[i],
            layer,
            fill: if det_um > 0.0 {
                fill_sum[i] / det_um
            } else {
                0.0
            },
        });
    }
    println!("{} nets with a route and an extraction", rows.len());
    for (lo, hi) in [
        (0.0, 10.0),
        (10.0, 30.0),
        (30.0, 100.0),
        (100.0, f64::INFINITY),
        (0.0, f64::INFINITY),
    ] {
        let sel: Vec<&Row> = rows
            .iter()
            .filter(|r| r.det_um >= lo && r.det_um < hi)
            .collect();
        let (mu, du, gu): (f64, f64, f64) = sel.iter().fold((0.0, 0.0, 0.0), |a, r| {
            (a.0 + r.model_um, a.1 + r.det_um, a.2 + r.gr_um)
        });
        println!(
            "length {lo}-{hi} um: model over detailed {:.3}, global route over detailed {:.3}",
            mu / du,
            gu / du
        );
    }

    // The tables.
    let mut classes: Vec<Class> = vec![("all".into(), Box::new(|_| true))];
    for (lo, hi) in [
        (0.0, 10.0),
        (10.0, 30.0),
        (30.0, 100.0),
        (100.0, f64::INFINITY),
    ] {
        let label = if hi.is_finite() {
            format!("detailed length {lo}-{hi} um")
        } else {
            format!("detailed length {lo}+ um")
        };
        classes.push((
            label,
            Box::new(move |r: &Row| r.det_um >= lo && r.det_um < hi),
        ));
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
    for (k, (lo, hi)) in [(f64::NEG_INFINITY, f1), (f1, f2), (f2, f64::INFINITY)]
        .into_iter()
        .enumerate()
    {
        classes.push((
            format!("fill third {} (below {f1:.2}, {f2:.2})", k + 1),
            Box::new(move |r: &Row| r.fill >= lo && (r.fill < hi || (hi == f64::INFINITY))),
        ));
    }
    let arms: [Arm; 5] = [
        ("est", |r| r.est),
        ("model", |r| Some(r.model)),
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
    let _ = writeln!(
        text,
        "{:<34}{:>6}  (each arm: bias rms_fF p10-p90 of the ratio to the extraction)",
        "", ""
    );
    for (name, f) in &classes {
        let sel: Vec<&Row> = rows.iter().filter(|r| f(r)).collect();
        let _ = write!(text, "{name:<34}{:>6}", sel.len());
        for (_, a) in &arms {
            let pairs: Vec<(f64, f64)> = sel
                .iter()
                .filter_map(|r| a(r).map(|v| (v, r.ext)))
                .collect();
            let _ = write!(text, "  {:<20}", stats(&pairs));
        }
        text.push('\n');
    }
    // The resistance.
    let rp: Vec<(f64, f64)> = rows.iter().map(|r| (r.model_r, r.ext_r)).collect();
    let _ = writeln!(
        text,
        "\nresistance (sum of the pieces, kOhm), model against extraction: {}",
        stats(&rp)
    );
    print!("{text}");

    if let Some(p) = &o.out {
        let mut t = String::from(
            "net\text_c\text_r\test_c\tmodel_c\tmodel_r\text_diag\tdet_diag\tgr_c\tdet_c\tlen_c\tdet_um\tgr_um\tlayer\tfill\n",
        );
        for r in &rows {
            let _ = writeln!(
                t,
                "{}\t{:.6}\t{:.6}\t{}\t{:.6}\t{:.6}\t{:.6}\t{:.6}\t{:.6}\t{:.6}\t{:.6}\t{:.3}\t{:.3}\t{}\t{:.4}",
                r.name,
                r.ext,
                r.ext_r,
                r.est.map_or("nan".into(), |v| format!("{v:.6}")),
                r.model,
                r.model_r,
                r.ext_diag,
                r.det_diag,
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

/// Prints the capacitance by table group and metal, the context and the neighbour distance of
/// the extraction against the model, per class of fill.
#[allow(
    clippy::too_many_lines,
    clippy::needless_range_loop,
    clippy::format_push_string,
    clippy::cast_precision_loss,
    reason = "a table printed for reading, indexed by metal and group"
)]
fn print_terms(
    ext: &[sc_extract::probe::ClassSums],
    model: &[sc_extract::probe::ClassSums],
    totals: &[(NetId, sc_extract::Terms)],
    model_diag: f64,
    variants: &[[f64; 4]],
) {
    use sc_extract::probe::{ClassSums, METALS};
    const GROUP: [&str; 4] = ["over0", "overn", "under", "ou"];
    let sum = |v: &[ClassSums]| {
        let mut a = ClassSums::default();
        for c in v {
            a.add(c);
        }
        a
    };
    let (e, m) = (sum(ext), sum(model));
    let diag: f64 = totals.iter().map(|(_, t)| t.fringe[4]).sum();
    println!(
        "\nterms by metal and group, model over extraction (fringe, coupling), fF of extraction in brackets"
    );
    for metal in 0..METALS {
        let le: f64 = e.length[metal].iter().take(4).sum();
        if le <= 0.0 {
            continue;
        }
        let mut line = format!(
            "metal {} length ext {:9.0} um model {:9.0} um |",
            metal + 1,
            le,
            m.length[metal].iter().take(4).sum::<f64>()
        );
        for g in 0..4 {
            let (ef, ec) = (e.cap[metal][g][0], e.cap[metal][g][1]);
            let (mf, mc) = (m.cap[metal][g][0], m.cap[metal][g][1]);
            let r = |a: f64, b: f64| {
                if b > 0.0 {
                    format!("{:5.2}", a / b)
                } else {
                    "    -".to_owned()
                }
            };
            line += &format!(
                " {} {} {} [{:.0}+{:.0}]",
                GROUP[g],
                r(mf, ef),
                r(mc, ec),
                ef,
                ec
            );
        }
        println!("{line}");
    }
    let (te, tm): (f64, f64) = (
        (0..METALS)
            .flat_map(|k| (0..4).map(move |g| (k, g)))
            .map(|(k, g)| e.cap[k][g][0] + e.cap[k][g][1])
            .sum(),
        (0..METALS)
            .flat_map(|k| (0..4).map(move |g| (k, g)))
            .map(|(k, g)| m.cap[k][g][0] + m.cap[k][g][1])
            .sum(),
    );
    println!(
        "wire terms without the diagonal: extraction {te:.0} fF, model {tm:.0} fF, ratio {:.3}",
        tm / te
    );
    println!(
        "diagonal: extraction {diag:.0} fF ({:.1} % of the net total), model {model_diag:.0} fF, ratio {:.3}",
        100.0 * diag / (te + diag),
        model_diag / diag
    );
    println!(
        "\nwire terms (no diagonal) of the model with the laws of the model or of the extraction, over the extraction, by metal"
    );
    println!("metal    model laws  extraction context  extraction distances  both");
    for metal in 0..METALS {
        let te: f64 = (0..4)
            .map(|g| e.cap[metal][g][0] + e.cap[metal][g][1])
            .sum();
        if te <= 0.0 {
            continue;
        }
        let v = variants[metal];
        println!(
            "metal {}  {:8.3}  {:8.3}  {:8.3}  {:8.3}",
            metal + 1,
            v[0] / te,
            v[1] / te,
            v[2] / te,
            v[3] / te
        );
    }
    let te: f64 = (0..METALS)
        .flat_map(|k| (0..4).map(move |g| (k, g)))
        .map(|(k, g)| e.cap[k][g][0] + e.cap[k][g][1])
        .sum();
    let tv: Vec<f64> = (0..4)
        .map(|i| variants.iter().map(|v| v[i]).sum::<f64>() / te)
        .collect();
    println!(
        "all      {:8.3}  {:8.3}  {:8.3}  {:8.3}",
        tv[0], tv[1], tv[2], tv[3]
    );
    println!(
        "\ncontext share of the length (over0 overn under ou), extraction | model, per class of fill and in all"
    );
    for (ci, name) in ["outside", "p<0.3", "p<0.6", "p<0.85", "p>=0.85"]
        .iter()
        .enumerate()
    {
        let (ce, cm) = (&ext[ci], &model[ci]);
        let (te, tm): (f64, f64) = (
            ce.length.iter().flat_map(|r| r.iter().take(4)).sum(),
            cm.length.iter().flat_map(|r| r.iter().take(4)).sum(),
        );
        if te <= 0.0 {
            continue;
        }
        let sh = |c: &ClassSums, t: f64| {
            (0..4)
                .map(|g| format!("{:5.3}", c.length.iter().map(|r| r[g]).sum::<f64>() / t))
                .collect::<Vec<_>>()
                .join(" ")
        };
        println!("{name:<8} {:9.0} um  {} | {}", te, sh(ce, te), sh(cm, tm));
    }
    println!(
        "\nneighbour distance in tracks (none, 1, 2, 3, 4+), share of the sides, extraction | model, by metal and class"
    );
    for metal in 0..METALS {
        for (ci, name) in ["outside", "p<0.3", "p<0.6", "p<0.85", "p>=0.85"]
            .iter()
            .enumerate()
        {
            let (ce, cm) = (&ext[ci].side[metal], &model[ci].side[metal]);
            let (te, tm): (f64, f64) = (ce.iter().sum(), cm.iter().sum());
            if te <= 0.0 || tm <= 0.0 {
                continue;
            }
            let sh = |c: &[f64; 11], t: f64| {
                format!(
                    "{:5.3} {:5.3} {:5.3} {:5.3} {:5.3}",
                    c[0] / t,
                    c[1] / t,
                    c[2] / t,
                    c[3] / t,
                    c[4..].iter().sum::<f64>() / t
                )
            };
            println!(
                "metal {} {name:<8} {:9.0} um  {} | {}",
                metal + 1,
                te / 2.0,
                sh(ce, te),
                sh(cm, tm)
            );
        }
    }
}

#[allow(clippy::needless_range_loop, reason = "indexed by group and distance")]
/// The context shares and the neighbour distance law (index `k - 1`, last: none) of the
/// extraction in a class of fill on a metal.
fn real_laws(
    ext: &[sc_extract::probe::ClassSums],
    class: usize,
    metal: usize,
) -> ([f64; 4], Vec<f64>) {
    let c = &ext[class];
    let len: f64 = c.length[metal].iter().take(4).sum();
    let mut share = [0.0; 4];
    if len > 0.0 {
        for g in 0..4 {
            share[g] = c.length[metal][g] / len;
        }
    }
    let tot: f64 = c.side[metal].iter().sum();
    let mut w = vec![0.0; 11];
    if tot > 0.0 {
        for k in 1..11 {
            w[k - 1] = c.side[metal][k] / tot;
        }
        w[10] = c.side[metal][0] / tot;
    }
    (share, w)
}

/// Splits the resistance of the extraction by wire layer, via and dangling end, and the
/// resistance of the model by the same classes.
#[allow(
    clippy::too_many_lines,
    clippy::cast_precision_loss,
    reason = "a table printed for reading"
)]
fn print_resistance(
    nets: &[(NetId, sc_db::RcNet)],
    model: &[NetRc],
    layers: &[LayerRate],
    lib_layers: &[sc_db::library::model::Layer],
    positions: &[usize],
) {
    use std::collections::BTreeMap;
    // Extraction: per class (wire on a layer or a via between two layers), the total, the part
    // on a resistor next to a pin node, the part that dangles (no pin behind it).
    let mut ext: BTreeMap<String, [f64; 3]> = BTreeMap::new();
    let name =
        |l: Option<LayerId>| l.map_or("?".to_owned(), |l| lib_layers[l.index()].name.clone());
    for (_, rc) in nets {
        let n = rc.nodes.len();
        let mut degree = vec![0_u32; n];
        for &(a, b, _) in &rc.res {
            degree[a as usize] += 1;
            degree[b as usize] += 1;
        }
        let mut dead = vec![false; rc.res.len()];
        loop {
            let mut changed = false;
            for (k, &(a, b, _)) in rc.res.iter().enumerate() {
                if dead[k] {
                    continue;
                }
                for (x, y) in [(a, b), (b, a)] {
                    let (x, y) = (x as usize, y as usize);
                    if degree[x] == 1 && rc.nodes[x].pin.is_none() {
                        dead[k] = true;
                        degree[x] -= 1;
                        degree[y] -= 1;
                        changed = true;
                        break;
                    }
                }
            }
            if !changed {
                break;
            }
        }
        for (k, &(a, b, r)) in rc.res.iter().enumerate() {
            let (la, lb) = (rc.nodes[a as usize].layer, rc.nodes[b as usize].layer);
            let class = if la == lb {
                format!("wire {}", name(la))
            } else {
                let (x, y) = (name(la), name(lb));
                format!(
                    "via {}",
                    if x < y {
                        format!("{x}-{y}")
                    } else {
                        format!("{y}-{x}")
                    }
                )
            };
            let e = ext.entry(class).or_insert([0.0; 3]);
            e[0] += r;
            if rc.nodes[a as usize].pin.is_some() || rc.nodes[b as usize].pin.is_some() {
                e[1] += r;
            }
            if dead[k] {
                e[2] += r;
            }
        }
    }
    // Model: wire by layer, vias by pair of route layers.
    let mut mdl: BTreeMap<String, f64> = BTreeMap::new();
    for m in model {
        for (l, um) in m.len_um.iter().enumerate() {
            *mdl.entry(format!("wire {}", lib_layers[positions[l]].name))
                .or_insert(0.0) += um * layers[l].r_kohm_per_um;
        }
    }
    let wires: f64 = mdl.values().sum();
    let all_model: f64 = model.iter().map(|m| m.r_kohm).sum();
    mdl.insert("via (all)".to_owned(), all_model - wires);
    println!(
        "\nresistance by class, kOhm summed over the nets: extraction (total | next to a pin | dangling) and model"
    );
    let (mut te, mut tm) = (0.0, 0.0);
    let mut keys: Vec<&String> = ext.keys().chain(mdl.keys()).collect();
    keys.sort();
    keys.dedup();
    for k in keys {
        let e = ext.get(k).copied().unwrap_or([0.0; 3]);
        let m = mdl.get(k).copied().unwrap_or(0.0);
        te += e[0];
        tm += m;
        println!(
            "{k:<18} {:10.1} | {:10.1} | {:10.1}   model {:10.1}",
            e[0], e[1], e[2], m
        );
    }
    println!(
        "{:<18} {te:10.1}   model {tm:10.1}   ratio {:.3}",
        "all",
        tm / te
    );
}
