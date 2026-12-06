//! The routability score of a placement, levels 1 to 3 of `bench place-eval --route`.
//!
//! Level 1 reads the maps of `place.rudy`, `place.congestion`, `route.estimate` and
//! `route.global` and reports, per provider, the use of each layer, ACE, and the `GCell`s per use
//! band on windows of 17 x 17 `GCell`s (about 117 um) and 3 x 3 `GCell`s, with the window metrics
//! of the placement (cell density, pins, RUDY, wire per pin) and their share outside the clean
//! envelope (`bench/reference/route-envelope.toml`). Level 2 adds one iteration 0 of
//! `route.detailed`: the violations per `GCell` by class and layer, their anatomy and the
//! predicted residual (the iteration 0 violations per band times the kept share of the band,
//! `bench/reference/route-kept-share.toml`). Level 3 runs `route.detailed` for N iterations and
//! reports the real residual per band; it writes the kept-share rows of the run.
//!
//! The method is our own (the notes of the route fundamental study); ACE is `sc_grid::rank`.
//!
//! Everything here is a pure function of the files `siliconcraft` writes, read in file order, so the
//! result does not depend on the thread count of `siliconcraft`. The passes over the `GCell`s are serial:
//! they cost O(`GCell`s) and O(violations), a few seconds against the minutes of the `siliconcraft` run
//! before them.

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    clippy::many_single_char_names,
    clippy::similar_names,
    reason = "counts and ratios of a report"
)]

use std::collections::BTreeMap;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

/// The use bands of a `GCell`, by the use of the window around it: the edges between them.
pub(crate) const BAND_EDGES: [f64; 4] = [0.6, 0.7, 0.8, 0.85];
/// The names of the bands, lowest first.
pub(crate) const BAND_NAMES: [&str; 5] = ["lt0.6", "0.6-0.7", "0.7-0.8", "0.8-0.85", "ge0.85"];
/// The windows: the name and the radius in `GCell`s (a radius of 8 is 17 x 17 `GCell`s).
pub(crate) const WINDOWS: [(&str, usize); 2] = [("w117", 8), ("w3", 1)];
/// A statistics window keeps this many `GCell`s (and the radius) from the edge of the die, so it
/// lies whole inside it, as the clean-design tables of the notes did.
const EDGE_MARGIN: usize = 3;
/// How near a violation must be to a signal pin shape to count as "near it", in microns: the
/// distance of the notes' anatomy. Whether it is tied to the kit's spacing is open.
pub(crate) const NEAR_PIN_UM: f64 = 0.2;
/// The fraction bits of the demand column of the RUDY map.
const DEMAND_FRAC_BITS: u32 = 16;
/// The fraction bits of the free tracks of a map.
const TRACK_FRAC_BITS: u32 = 8;
/// A master is listed in the anatomy with at least this many instances or this share of the
/// located violations.
const MASTER_MIN_INSTANCES: u64 = 1000;
const MASTER_MIN_SHARE: f64 = 0.01;
/// The clean-design windows carry the metrics of this provider's use.
pub(crate) const ENVELOPE_PROVIDER: &str = "route.global";

/// The band of a use value.
pub(crate) fn band_of(u: f64) -> usize {
    BAND_EDGES.iter().take_while(|e| u >= **e).count()
}

// ---------------------------------------------------------------------------------------------
// Reading the maps.

/// A tile map of `route.estimate`, `route.global` or `place.congestion`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct TileMap {
    pub nx: usize,
    pub ny: usize,
    /// The tile side in DBU.
    pub tile_dbu: i64,
    /// The lower-left corner of tile (0, 0) in DBU: the origin of the grid.
    pub origin: [i64; 2],
    pub layers: Vec<String>,
    /// Per layer and tile: free tracks times 2^8.
    pub free: Vec<Vec<i64>>,
    /// Per layer and tile: the wire in DBU; empty when the map has no per-layer demand.
    pub dem: Vec<Vec<i64>>,
    /// Per tile: the demand column (DBU of wire; RUDY maps carry 2^16 times that).
    pub demand: Vec<i64>,
}

fn field<T: std::str::FromStr>(f: &[&str], k: usize, line: usize) -> Result<T> {
    f.get(k)
        .and_then(|s| s.parse().ok())
        .with_context(|| format!("line {line}: column {k} is missing or not a number"))
}

/// One line of a tile map: column, row, x, y, demand, free tracks and demand per layer.
type MapRow = (usize, usize, i64, i64, i64, Vec<i64>, Vec<i64>);

/// Reads a tile map: header lines, then `column row x y demand capacity <layers> [<layer
/// demands>]`.
pub(crate) fn parse_tile_map(text: &str) -> Result<TileMap> {
    let mut lines = text
        .lines()
        .enumerate()
        .filter(|(_, l)| !l.starts_with('#'));
    let (_, head) = lines.next().context("the map has no header")?;
    let names: Vec<&str> = head.split('\t').collect();
    if names.len() < 6 || names[..6] != ["column", "row", "x", "y", "demand", "capacity"] {
        bail!("the map header is not `column row x y demand capacity ...`");
    }
    let rest = &names[6..];
    let (n, per_layer) = if rest.len().is_multiple_of(2)
        && !rest.is_empty()
        && rest[rest.len() / 2..]
            .iter()
            .zip(&rest[..rest.len() / 2])
            .all(|(d, l)| *d == format!("{l}.demand"))
    {
        (rest.len() / 2, true)
    } else {
        (rest.len(), false)
    };
    let layers: Vec<String> = rest[..n].iter().map(|s| (*s).to_owned()).collect();
    let mut cells: Vec<MapRow> = Vec::new();
    for (i, l) in lines {
        let f: Vec<&str> = l.split('\t').collect();
        let line = i + 1;
        let col: usize = field(&f, 0, line)?;
        let row: usize = field(&f, 1, line)?;
        let free = (0..n)
            .map(|k| field::<i64>(&f, 6 + k, line))
            .collect::<Result<Vec<_>>>()?;
        let dem = if per_layer {
            (0..n)
                .map(|k| field::<i64>(&f, 6 + n + k, line))
                .collect::<Result<Vec<_>>>()?
        } else {
            Vec::new()
        };
        cells.push((
            col,
            row,
            field(&f, 2, line)?,
            field(&f, 3, line)?,
            field(&f, 4, line)?,
            free,
            dem,
        ));
    }
    if cells.is_empty() {
        bail!("the map has no tile");
    }
    let nx = cells.iter().map(|c| c.0).max().unwrap_or(0) + 1;
    let ny = cells.iter().map(|c| c.1).max().unwrap_or(0) + 1;
    if cells.len() != nx * ny {
        bail!("the map has {} tiles, not {nx} x {ny}", cells.len());
    }
    let (tile_dbu, origin) = if nx > 1 {
        let a = cells.iter().find(|c| c.0 == 0 && c.1 == 0);
        let b = cells.iter().find(|c| c.0 == 1 && c.1 == 0);
        match (a, b) {
            (Some(a), Some(b)) => (b.2 - a.2, [a.2, a.3]),
            _ => bail!("the map lacks tile (0, 0) or (1, 0)"),
        }
    } else {
        bail!("the map has one column; the tile side is not known");
    };
    let mut m = TileMap {
        nx,
        ny,
        tile_dbu,
        origin,
        layers,
        free: vec![vec![0; nx * ny]; n],
        dem: if per_layer {
            vec![vec![0; nx * ny]; n]
        } else {
            Vec::new()
        },
        demand: vec![0; nx * ny],
    };
    for (col, row, _, _, demand, free, dem) in cells {
        let i = row * nx + col;
        m.demand[i] = demand;
        for k in 0..n {
            m.free[k][i] = free[k];
            if per_layer {
                m.dem[k][i] = dem[k];
            }
        }
    }
    Ok(m)
}

/// The map of `place.rudy`: per tile the demand (DBU of wire times 2^16), the area of the cells
/// (DBU squared) and the pins.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RudyMap {
    pub nx: usize,
    pub ny: usize,
    pub rudy: Vec<i64>,
    pub area: Vec<u64>,
    pub pins: Vec<u32>,
}

pub(crate) fn parse_rudy_map(text: &str) -> Result<RudyMap> {
    let mut rows = Vec::new();
    let mut head_seen = false;
    for (i, l) in text.lines().enumerate() {
        if l.starts_with('#') {
            continue;
        }
        if !head_seen {
            if l != "column\trow\tx\ty\tdemand\tcell_area\tpins" {
                bail!("the RUDY map header is `{l}`");
            }
            head_seen = true;
            continue;
        }
        let f: Vec<&str> = l.split('\t').collect();
        rows.push((
            field::<usize>(&f, 0, i + 1)?,
            field::<usize>(&f, 1, i + 1)?,
            field::<i64>(&f, 4, i + 1)?,
            field::<u64>(&f, 5, i + 1)?,
            field::<u32>(&f, 6, i + 1)?,
        ));
    }
    if rows.is_empty() {
        bail!("the RUDY map has no tile");
    }
    let nx = rows.iter().map(|r| r.0).max().unwrap_or(0) + 1;
    let ny = rows.iter().map(|r| r.1).max().unwrap_or(0) + 1;
    if rows.len() != nx * ny {
        bail!("the RUDY map has {} tiles, not {nx} x {ny}", rows.len());
    }
    let mut m = RudyMap {
        nx,
        ny,
        rudy: vec![0; nx * ny],
        area: vec![0; nx * ny],
        pins: vec![0; nx * ny],
    };
    for (c, r, d, a, p) in rows {
        let i = r * nx + c;
        m.rudy[i] = d;
        m.area[i] = a;
        m.pins[i] = p;
    }
    Ok(m)
}

// ---------------------------------------------------------------------------------------------
// Window sums.

/// Prefix sums of one value per `GCell`.
pub(crate) struct Psum {
    nx: usize,
    ny: usize,
    s: Vec<f64>,
}

impl Psum {
    pub(crate) fn new(nx: usize, ny: usize, v: &[f64]) -> Psum {
        let w = nx + 1;
        let mut s = vec![0.0; w * (ny + 1)];
        for y in 0..ny {
            let mut row = 0.0;
            for x in 0..nx {
                row += v[y * nx + x];
                s[(y + 1) * w + x + 1] = s[y * w + x + 1] + row;
            }
        }
        Psum { nx, ny, s }
    }

    /// The sum over the window of radius `k` around `GCell` `(x, y)`, clipped at the die, and its
    /// `GCell` count.
    pub(crate) fn win(&self, x: usize, y: usize, k: usize) -> (f64, usize) {
        let (x0, x1) = (x.saturating_sub(k), (x + k + 1).min(self.nx));
        let (y0, y1) = (y.saturating_sub(k), (y + k + 1).min(self.ny));
        let w = self.nx + 1;
        let s =
            self.s[y1 * w + x1] - self.s[y0 * w + x1] - self.s[y1 * w + x0] + self.s[y0 * w + x0];
        (s, (x1 - x0) * (y1 - y0))
    }
}

/// The value at `q` of the sorted values: the smallest value that a share `q` of them do not
/// exceed (index `ceil(q n) - 1`). The one rule of every percentile of the report.
pub(crate) fn percentile(sorted: &[f64], q: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    sorted[((q * sorted.len() as f64).ceil() as usize).clamp(1, sorted.len()) - 1]
}

fn sorted(mut v: Vec<f64>) -> Vec<f64> {
    v.sort_by(f64::total_cmp);
    v
}

// ---------------------------------------------------------------------------------------------
// The placement and a provider on one grid.

/// What the placement gives on the grid: per `GCell`.
pub(crate) struct Place {
    pub nx: usize,
    pub ny: usize,
    pub tile_dbu: i64,
    /// The lower-left corner of the grid in DBU.
    pub origin: [i64; 2],
    pub dbu_per_um: i64,
    /// The cell area in DBU squared.
    pub area: Vec<f64>,
    pub pins: Vec<f64>,
    /// RUDY wire in DBU.
    pub rudy: Vec<f64>,
}

impl Place {
    pub(crate) fn new(r: &RudyMap, tile_dbu: i64, origin: [i64; 2], dbu_per_um: i64) -> Place {
        Place {
            nx: r.nx,
            ny: r.ny,
            tile_dbu,
            origin,
            dbu_per_um,
            area: r.area.iter().map(|&a| a as f64).collect(),
            pins: r.pins.iter().map(|&p| f64::from(p)).collect(),
            rudy: r
                .rudy
                .iter()
                .map(|&d| d as f64 / f64::from(1_u32 << DEMAND_FRAC_BITS))
                .collect(),
        }
    }
}

/// The sum over the layers per `GCell`.
fn sum_layers(v: &[Vec<f64>], n: usize) -> Vec<f64> {
    (0..n).map(|i| v.iter().map(|l| l[i]).sum()).collect()
}

/// A source of congestion on the grid: free track length and wire demand per layer, in DBU.
pub(crate) struct Provider {
    pub id: String,
    pub layers: Vec<String>,
    pub free: Vec<Vec<f64>>,
    pub dem: Vec<Vec<f64>>,
}

impl Provider {
    /// From a map with per-layer demand (`route.estimate`, `route.global`).
    pub(crate) fn of_layers(id: &str, m: &TileMap) -> Result<Provider> {
        if m.dem.is_empty() {
            bail!("the map of {id} has no per-layer demand");
        }
        let side = m.tile_dbu as f64 / f64::from(1_u32 << TRACK_FRAC_BITS);
        Ok(Provider {
            id: id.to_owned(),
            layers: m.layers.clone(),
            free: m
                .free
                .iter()
                .map(|l| l.iter().map(|&t| t as f64 * side).collect())
                .collect(),
            dem: m
                .dem
                .iter()
                .map(|l| l.iter().map(|&d| d as f64).collect())
                .collect(),
        })
    }

    /// From the map of `place.congestion`: one "layer" holding the RUDY demand over the free
    /// tracks of all layers.
    pub(crate) fn of_rudy(id: &str, m: &TileMap) -> Provider {
        let side = m.tile_dbu as f64 / f64::from(1_u32 << TRACK_FRAC_BITS);
        let n = m.nx * m.ny;
        let free = (0..n)
            .map(|i| m.free.iter().map(|l| l[i] as f64 * side).sum())
            .collect();
        Provider {
            id: id.to_owned(),
            layers: vec!["all".to_owned()],
            free: vec![free],
            dem: vec![
                m.demand
                    .iter()
                    .map(|&d| d as f64 / f64::from(1_u32 << DEMAND_FRAC_BITS))
                    .collect(),
            ],
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The scores.

/// The use of one layer over the die.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct LayerUse {
    pub layer: String,
    /// Demand over free track length over the die.
    pub mean: f64,
    /// The smallest use that 95 percent of the `GCell`s with free tracks do not exceed.
    pub p95: f64,
    pub peak: f64,
    /// `GCell`s with demand and no free track (not in `p95` and `peak`).
    pub blocked_gcells: u64,
}

/// What a provider says of the placement.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct ProviderScore {
    pub layers: Vec<LayerUse>,
    pub all: LayerUse,
    /// The mean use of the top 0.5, 1, 2 and 5 percent of the `GCell`s (`sc_grid::rank`).
    pub ace: [f64; 4],
}

fn use_of(d: f64, f: f64) -> Option<f64> {
    (f > 0.0).then(|| d / f)
}

fn layer_use(name: &str, dem: &[f64], free: &[f64]) -> LayerUse {
    let (sd, sf): (f64, f64) = (dem.iter().sum(), free.iter().sum());
    let mut uses = Vec::new();
    let mut blocked = 0;
    for (&d, &f) in dem.iter().zip(free) {
        match use_of(d, f) {
            Some(u) => uses.push(u),
            None if d > 0.0 => blocked += 1,
            None => {}
        }
    }
    let s = sorted(uses);
    let p95 = percentile(&s, 0.95);
    LayerUse {
        layer: name.to_owned(),
        mean: if sf > 0.0 { sd / sf } else { 0.0 },
        p95,
        peak: s.last().copied().unwrap_or(0.0),
        blocked_gcells: blocked,
    }
}

pub(crate) fn provider_score(p: &Provider, n: usize) -> ProviderScore {
    let layers: Vec<LayerUse> = p
        .layers
        .iter()
        .enumerate()
        .map(|(k, name)| layer_use(name, &p.dem[k], &p.free[k]))
        .collect();
    let dem = sum_layers(&p.dem, n);
    let free = sum_layers(&p.free, n);
    let all = layer_use("all", &dem, &free);
    let mut ranked: Vec<(f64, usize)> = (0..n)
        .filter_map(|i| use_of(dem[i], free[i]).map(|u| (u, i)))
        .collect();
    sc_grid::rank::rank_desc(&mut ranked);
    let t = sc_grid::rank::top_shares(&ranked);
    ProviderScore {
        layers,
        all,
        ace: [t[0].mean, t[1].mean, t[2].mean, t[3].mean],
    }
}

/// The clean envelope: the largest value of each window metric over the clean designs, per
/// window.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Envelope {
    /// The kit of the clean designs.
    pub kit: String,
    /// The `GCell` side of the grid they were measured on, in microns.
    pub tile_um: f64,
    pub w117: BTreeMap<String, f64>,
    pub w3: BTreeMap<String, f64>,
    /// Where the numbers come from.
    #[allow(dead_code, reason = "the record of the source; read by a person")]
    pub source: String,
}

impl Envelope {
    pub(crate) fn parse(text: &str) -> Result<Envelope> {
        let e: Envelope = toml::from_str(text).context("the envelope file")?;
        for (w, m) in [("w117", &e.w117), ("w3", &e.w3)] {
            for k in WINDOW_METRICS {
                if !m.contains_key(k) {
                    bail!("the envelope has no `{k}` in [{w}]");
                }
            }
        }
        Ok(e)
    }

    fn of(&self, window: &str) -> Result<&BTreeMap<String, f64>> {
        match window {
            "w117" => Ok(&self.w117),
            "w3" => Ok(&self.w3),
            _ => bail!("the envelope has no window `{window}`"),
        }
    }

    /// The envelope holds for this kit and `GCell` side; a difference is an error that names
    /// both values.
    pub(crate) fn check(&self, kit: &str, tile_um: f64) -> Result<()> {
        same_grid("the envelope", &self.kit, self.tile_um, kit, tile_um)
    }
}

/// Refuses a data file made for another kit or `GCell` side.
fn same_grid(what: &str, kit: &str, tile_um: f64, want_kit: &str, want_tile_um: f64) -> Result<()> {
    if kit != want_kit {
        bail!("{what} is for the kit `{kit}`, the placement is of the kit `{want_kit}`");
    }
    if (tile_um - want_tile_um).abs() > 1e-9 {
        bail!("{what} is for GCells of {tile_um} um, the grid has {want_tile_um} um");
    }
    Ok(())
}

/// The metrics of a window, in the order of the tables.
pub(crate) const WINDOW_METRICS: [&str; 5] = ["dens", "pins", "rudy", "wpp", "use15"];

/// The window metrics of one window: cell density, signal pins per um squared, RUDY wire per um
/// squared, wire per pin in um and the use of the envelope provider.
fn window_metrics(pl: &Place, sums: &WinSums, x: usize, y: usize, k: usize) -> [f64; 5] {
    let um = pl.dbu_per_um as f64;
    let (a, n) = sums.area.win(x, y, k);
    let (p, _) = sums.pins.win(x, y, k);
    let (r, _) = sums.rudy.win(x, y, k);
    let tile2 = (pl.tile_dbu * pl.tile_dbu) as f64;
    let area = n as f64 * tile2;
    let dens = a / area;
    let pins = p / area * um * um;
    let rudy = r / area * um;
    let wpp = if pins > 0.0 { rudy / pins } else { 0.0 };
    let (d, _) = sums.dem.win(x, y, k);
    let (f, _) = sums.free.win(x, y, k);
    let u = if f > 0.0 { d / f } else { 0.0 };
    [dens, pins, rudy, wpp, u]
}

/// The prefix sums a window needs.
pub(crate) struct WinSums {
    area: Psum,
    pins: Psum,
    rudy: Psum,
    dem: Psum,
    free: Psum,
}

impl WinSums {
    pub(crate) fn new(pl: &Place, p: &Provider) -> WinSums {
        let n = pl.nx * pl.ny;
        let ps = |v: &[f64]| Psum::new(pl.nx, pl.ny, v);
        WinSums {
            area: ps(&pl.area),
            pins: ps(&pl.pins),
            rudy: ps(&pl.rudy),
            dem: ps(&sum_layers(&p.dem, n)),
            free: ps(&sum_layers(&p.free, n)),
        }
    }
}

/// The score of a group of `GCell`s on one window size.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct WindowScore {
    /// The windows in the statistics (whole inside the die, centre in the group).
    pub windows: u64,
    /// p50, p90 and p99 of each window metric.
    pub metrics: BTreeMap<String, [f64; 3]>,
    /// The share of the windows above the clean maximum, per metric, and `any` for a window
    /// above it on one metric or more.
    pub outside_envelope: BTreeMap<String, f64>,
    /// The `GCell`s of the group per use band of the window around them, per provider.
    pub bands: BTreeMap<String, [u64; 5]>,
}

/// One group of `GCell`s: the region or the rest, or all.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct GroupScore {
    pub gcells: u64,
    /// Signal pins per site of cell area.
    pub pins_per_site: f64,
    pub w117: WindowScore,
    pub w3: WindowScore,
}

/// The `GCell`s of a group, as a mask.
pub(crate) fn group_mask(pl: &Place, boxes: &[[i64; 4]]) -> Vec<bool> {
    let mut m = vec![false; pl.nx * pl.ny];
    for y in 0..pl.ny {
        for x in 0..pl.nx {
            let (cx, cy) = (
                pl.origin[0] + (x as i64) * pl.tile_dbu + pl.tile_dbu / 2,
                pl.origin[1] + (y as i64) * pl.tile_dbu + pl.tile_dbu / 2,
            );
            m[y * pl.nx + x] = boxes
                .iter()
                .any(|b| cx >= b[0] && cx < b[2] && cy >= b[1] && cy < b[3]);
        }
    }
    m
}

/// Scores one group.
pub(crate) fn group_score(
    pl: &Place,
    providers: &[(&Provider, WinSums)],
    mask: &[bool],
    envelope: &Envelope,
    site_um2: f64,
) -> Result<GroupScore> {
    let envp = providers
        .iter()
        .find(|(p, _)| p.id == ENVELOPE_PROVIDER)
        .or_else(|| providers.first())
        .context("no provider")?;
    let gcells = mask.iter().filter(|&&m| m).count() as u64;
    let (area, pins): (f64, f64) = mask
        .iter()
        .enumerate()
        .filter(|(_, m)| **m)
        .fold((0.0, 0.0), |a, (i, _)| (a.0 + pl.area[i], a.1 + pl.pins[i]));
    let um2 = (pl.dbu_per_um * pl.dbu_per_um) as f64;
    let sites = area / um2 / site_um2;
    let mut out = Vec::new();
    for (wname, k) in WINDOWS {
        let m = EDGE_MARGIN + k;
        let mut cols: Vec<Vec<f64>> = vec![Vec::new(); WINDOW_METRICS.len()];
        let mut over = vec![0_u64; WINDOW_METRICS.len() + 1];
        let mut n = 0_u64;
        let limit = envelope.of(wname)?;
        for y in m..pl.ny.saturating_sub(m) {
            for x in m..pl.nx.saturating_sub(m) {
                if !mask[y * pl.nx + x] {
                    continue;
                }
                let v = window_metrics(pl, &envp.1, x, y, k);
                n += 1;
                let mut any = false;
                for (j, name) in WINDOW_METRICS.iter().enumerate() {
                    cols[j].push(v[j]);
                    if v[j] > limit[*name] {
                        over[j] += 1;
                        any = true;
                    }
                }
                over[WINDOW_METRICS.len()] += u64::from(any);
            }
        }
        let mut metrics = BTreeMap::new();
        for (j, c) in cols.into_iter().enumerate() {
            let s = sorted(c);
            metrics.insert(
                WINDOW_METRICS[j].to_owned(),
                [
                    percentile(&s, 0.5),
                    percentile(&s, 0.9),
                    percentile(&s, 0.99),
                ],
            );
        }
        let share = |c: u64| if n > 0 { c as f64 / n as f64 } else { 0.0 };
        let mut outside = BTreeMap::new();
        for (j, name) in WINDOW_METRICS.iter().enumerate() {
            outside.insert((*name).to_owned(), share(over[j]));
        }
        outside.insert("any".to_owned(), share(over[WINDOW_METRICS.len()]));
        let mut bands = BTreeMap::new();
        for (p, s) in providers {
            let mut b = [0_u64; 5];
            for y in 0..pl.ny {
                for x in 0..pl.nx {
                    if mask[y * pl.nx + x] {
                        let (d, _) = s.dem.win(x, y, k);
                        let (f, _) = s.free.win(x, y, k);
                        let u = if f > 0.0 { d / f } else { 0.0 };
                        b[band_of(u)] += 1;
                    }
                }
            }
            bands.insert(p.id.clone(), b);
        }
        out.push(WindowScore {
            windows: n,
            metrics,
            outside_envelope: outside,
            bands,
        });
    }
    let w3 = out.pop().context("window")?;
    let w117 = out.pop().context("window")?;
    Ok(GroupScore {
        gcells,
        pins_per_site: if sites > 0.0 { pins / sites } else { 0.0 },
        w117,
        w3,
    })
}

/// The window use of every `GCell` (radius `k`, clipped at the die) for a provider.
pub(crate) fn window_use(pl: &Place, s: &WinSums, k: usize) -> Vec<f64> {
    let mut u = vec![0.0; pl.nx * pl.ny];
    for y in 0..pl.ny {
        for x in 0..pl.nx {
            let (d, _) = s.dem.win(x, y, k);
            let (f, _) = s.free.win(x, y, k);
            u[y * pl.nx + x] = if f > 0.0 { d / f } else { 0.0 };
        }
    }
    u
}

// ---------------------------------------------------------------------------------------------
// The kept-share table.

/// One row of `bench/reference/route-kept-share.toml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct KeptRow {
    /// The band, one of [`BAND_NAMES`].
    pub band: String,
    /// The share of the iteration 0 violations of the band that are left after `iterations`.
    pub kept: f64,
    pub design: String,
    /// The commit of the tool (placement, global router, detailed router) that made the row.
    pub commit: String,
    pub iterations: u32,
    /// The kit and the `GCell` side in microns of the run.
    pub kit: String,
    pub tile_um: f64,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct KeptTable {
    pub row: Vec<KeptRow>,
}

impl KeptTable {
    pub(crate) fn parse(text: &str) -> Result<KeptTable> {
        let t: KeptTable = toml::from_str(text).context("the kept-share table")?;
        for r in &t.row {
            if !BAND_NAMES.contains(&r.band.as_str()) {
                bail!("kept-share row of unknown band `{}`", r.band);
            }
        }
        Ok(t)
    }

    /// The rows are for this kit, `GCell` side and number of iterations; a difference between
    /// a row and the run, or between two rows, is an error that names both values.
    pub(crate) fn check(&self, kit: &str, tile_um: f64, iterations: u32) -> Result<()> {
        for r in &self.row {
            same_grid(
                &format!("the kept-share row `{}`", r.band),
                &r.kit,
                r.tile_um,
                kit,
                tile_um,
            )?;
            if r.iterations != iterations {
                bail!(
                    "the kept-share row `{}` is after {} iterations, the run asks for {iterations}",
                    r.band,
                    r.iterations
                );
            }
        }
        Ok(())
    }

    /// The kept share of `band`; a missing row is an error that names the band.
    pub(crate) fn kept(&self, band: usize) -> Result<f64> {
        self.row
            .iter()
            .find(|r| r.band == BAND_NAMES[band])
            .map(|r| r.kept)
            .with_context(|| {
                format!(
                    "the kept-share table has no row for the band {}",
                    BAND_NAMES[band]
                )
            })
    }
}

/// The residual predicted from iteration 0: per band, the violations times the kept share.
pub(crate) fn predicted_residual(
    v0_by_band: &[f64; 5],
    kept: &KeptTable,
) -> Result<([f64; 5], f64)> {
    let mut by = [0.0; 5];
    for (b, v) in v0_by_band.iter().enumerate() {
        // A band without violations needs no row.
        if *v > 0.0 {
            by[b] = v * kept.kept(b)?;
        }
    }
    Ok((by, by.iter().sum()))
}

// ---------------------------------------------------------------------------------------------
// Violations.

/// A violation as the files give it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Viol {
    pub rule: String,
    pub layer: String,
    pub lo: [i64; 2],
    pub hi: [i64; 2],
    pub power: bool,
    /// Gap in DBU to the nearest signal pin shape, none when farther than the file's cap.
    pub pin_gap: Option<i64>,
    pub cell: Option<String>,
}

/// Reads `violations_out` and its `anatomy_out` (same order, one line each). The anatomy is
/// optional: without it a violation has no gap and no cell.
pub(crate) fn parse_violations(viol: &str, anatomy: Option<&str>) -> Result<Vec<Viol>> {
    let mut a = anatomy.map(|t| t.lines());
    if let Some(a) = a.as_mut()
        && a.next() != Some("pin_gap\tsupply\tcell")
    {
        bail!("the anatomy file has no `pin_gap<TAB>supply<TAB>cell` header");
    }
    let mut lines = viol.lines();
    if lines
        .next()
        .is_none_or(|h| !h.starts_with("code\trule\tlayer"))
    {
        bail!("the violation file has no header");
    }
    let mut out = Vec::new();
    for (i, l) in lines.enumerate() {
        let f: Vec<&str> = l.split('\t').collect();
        let c = |k: usize| field::<i64>(&f, k, i + 2);
        let (gap, power, cell) = match a.as_mut() {
            Some(a) => {
                let al = a
                    .next()
                    .with_context(|| format!("the anatomy file ends before violation {i}"))?;
                let af: Vec<&str> = al.split('\t').collect();
                let [g, sup, m] = af[..] else {
                    bail!("an anatomy line has not three fields: `{al}`");
                };
                (
                    if g.is_empty() {
                        None
                    } else {
                        Some(g.parse().context("a pin gap")?)
                    },
                    match sup {
                        "0" => false,
                        "1" => true,
                        _ => bail!("the supply flag of an anatomy line is `{sup}`"),
                    },
                    if m.is_empty() {
                        None
                    } else {
                        Some(m.to_owned())
                    },
                )
            }
            None => (None, false, None),
        };
        out.push(Viol {
            rule: f
                .get(1)
                .context("a violation line has no rule")?
                .to_string(),
            layer: f
                .get(2)
                .context("a violation line has no layer")?
                .to_string(),
            lo: [c(3)?, c(4)?],
            hi: [c(5)?, c(6)?],
            power,
            pin_gap: gap,
            cell,
        });
    }
    if let Some(a) = a.as_mut()
        && a.next().is_some()
    {
        bail!("the anatomy file has more lines than the violation file");
    }
    Ok(out)
}

/// The `GCell` of the lower-left corner of a violation marker.
pub(crate) fn gcell_of(pl: &Place, v: &Viol) -> usize {
    let x = ((v.lo[0] - pl.origin[0]).max(0) / pl.tile_dbu) as usize;
    let y = ((v.lo[1] - pl.origin[1]).max(0) / pl.tile_dbu) as usize;
    y.min(pl.ny - 1) * pl.nx + x.min(pl.nx - 1)
}

/// Violations per `GCell`.
pub(crate) fn per_gcell(pl: &Place, v: &[Viol]) -> Vec<f64> {
    let mut a = vec![0.0; pl.nx * pl.ny];
    for x in v {
        a[gcell_of(pl, x)] += 1.0;
    }
    a
}

/// Iteration 0 per band: the `GCell`s and the violations of each band, for the `GCell`s of a mask.
pub(crate) fn by_band(use_w: &[f64], viol: &[f64], mask: &[bool]) -> ([u64; 5], [f64; 5]) {
    let (mut n, mut v) = ([0_u64; 5], [0.0; 5]);
    for i in 0..use_w.len() {
        if mask[i] {
            let b = band_of(use_w[i]);
            n[b] += 1;
            v[b] += viol[i];
        }
    }
    (n, v)
}

/// Spearman's rank correlation of two series over the `GCell`s of a mask (ties take the mean of
/// their ranks): how well the order of the window use predicts the order of the violations.
/// 0 when a series is constant or the mask holds fewer than two `GCell`s.
pub(crate) fn spearman(x: &[f64], y: &[f64], mask: &[bool]) -> f64 {
    let idx: Vec<usize> = (0..x.len()).filter(|&i| mask[i]).collect();
    if idx.len() < 2 {
        return 0.0;
    }
    let ranks = |v: &dyn Fn(usize) -> f64| -> Vec<f64> {
        let mut order: Vec<usize> = (0..idx.len()).collect();
        order.sort_by(|&a, &b| v(idx[a]).total_cmp(&v(idx[b])).then(a.cmp(&b)));
        let mut r = vec![0.0; idx.len()];
        let mut i = 0;
        while i < order.len() {
            let mut j = i;
            while j + 1 < order.len() && v(idx[order[j + 1]]).total_cmp(&v(idx[order[i]])).is_eq() {
                j += 1;
            }
            let mean = (i + j) as f64 / 2.0 + 1.0;
            for &k in &order[i..=j] {
                r[k] = mean;
            }
            i = j + 1;
        }
        r
    };
    let (a, b) = (ranks(&|i| x[i]), ranks(&|i| y[i]));
    let n = a.len() as f64;
    let (ma, mb) = (a.iter().sum::<f64>() / n, b.iter().sum::<f64>() / n);
    let (mut sab, mut saa, mut sbb) = (0.0, 0.0, 0.0);
    for (u, w) in a.iter().zip(&b) {
        sab += (u - ma) * (w - mb);
        saa += (u - ma) * (u - ma);
        sbb += (w - mb) * (w - mb);
    }
    if saa > 0.0 && sbb > 0.0 {
        sab / (saa * sbb).sqrt()
    } else {
        0.0
    }
}

/// The error of the band means as a predictor of the violations of a `GCell`: the sum over the
/// `GCell`s of a mask of the absolute difference between its violations and the mean of its band,
/// over the sum of the violations. 0 is a perfect prediction; the error grows with the spread of
/// the violations inside a band, and it can pass 1.
pub(crate) fn band_error(use_w: &[f64], viol: &[f64], mask: &[bool]) -> f64 {
    let (n, v) = by_band(use_w, viol, mask);
    let total: f64 = v.iter().sum();
    if total <= 0.0 {
        return 0.0;
    }
    let mut err = 0.0;
    for i in 0..use_w.len() {
        if mask[i] {
            let b = band_of(use_w[i]);
            err += (viol[i] - v[b] / n[b] as f64).abs();
        }
    }
    err / total
}

/// One class (rule) and layer of the violations.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct ClassLayer {
    pub rule: String,
    pub layer: String,
    pub count: u64,
    /// Share (0 to 1) of the markers that touch a signal pin shape.
    pub touch_pin: f64,
    /// Share within [`NEAR_PIN_UM`] of one (touching included).
    pub near_pin: f64,
    /// Share with a supply net among the owners.
    pub power: f64,
    /// Share in the group `region` (all of the `GCell`s when no region is given).
    pub in_region: f64,
}

pub(crate) fn by_class_layer(
    pl: &Place,
    v: &[Viol],
    region: &[bool],
    near_dbu: i64,
) -> Vec<ClassLayer> {
    let mut m: BTreeMap<(String, String), [u64; 5]> = BTreeMap::new();
    for x in v {
        let a = m.entry((x.rule.clone(), x.layer.clone())).or_default();
        a[0] += 1;
        a[1] += u64::from(x.pin_gap == Some(0));
        a[2] += u64::from(x.pin_gap.is_some_and(|g| g <= near_dbu));
        a[3] += u64::from(x.power);
        a[4] += u64::from(region[gcell_of(pl, x)]);
    }
    let mut out: Vec<ClassLayer> = m
        .into_iter()
        .map(|((rule, layer), a)| {
            let n = a[0] as f64;
            ClassLayer {
                rule,
                layer,
                count: a[0],
                touch_pin: a[1] as f64 / n,
                near_pin: a[2] as f64 / n,
                power: a[3] as f64 / n,
                in_region: a[4] as f64 / n,
            }
        })
        .collect();
    out.sort_by(|a, b| {
        b.count
            .cmp(&a.count)
            .then(a.rule.cmp(&b.rule))
            .then(a.layer.cmp(&b.layer))
    });
    out
}

/// One master: its violations against the number its place predicts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct MasterRow {
    pub master: String,
    pub instances: u64,
    /// Share of the instances in the region.
    pub in_region: f64,
    pub violations: u64,
    pub per_instance: f64,
    /// Observed over expected from the violation density of the 3 x 3 `GCell`s around each
    /// instance times its area.
    pub observed_over_expected: f64,
}

/// An instance of the design: master, lower-left corner and size in DBU.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Inst {
    pub master: String,
    pub centre: [i64; 2],
    pub area: f64,
}

/// Per master the violations observed under its instances and the number expected from the
/// density of the violations around them: the violations of the 3 x 3 `GCell`s of an instance
/// per area, times its area. Both counts are of the located violations (those with a master
/// under them), so a violation over no cell is in neither.
pub(crate) fn by_master(pl: &Place, v: &[Viol], insts: &[Inst], region: &[bool]) -> Vec<MasterRow> {
    let located: Vec<Viol> = v.iter().filter(|x| x.cell.is_some()).cloned().collect();
    let vg = per_gcell(pl, &located);
    let psum = Psum::new(pl.nx, pl.ny, &vg);
    let tile2 = (pl.tile_dbu * pl.tile_dbu) as f64;
    let at = |c: [i64; 2]| {
        let x = (((c[0] - pl.origin[0]).max(0) / pl.tile_dbu) as usize).min(pl.nx - 1);
        let y = (((c[1] - pl.origin[1]).max(0) / pl.tile_dbu) as usize).min(pl.ny - 1);
        (x, y)
    };
    let mut obs: BTreeMap<&str, u64> = BTreeMap::new();
    let mut located = 0_u64;
    for x in v {
        if let Some(c) = &x.cell {
            *obs.entry(c.as_str()).or_default() += 1;
            located += 1;
        }
    }
    let mut cnt: BTreeMap<&str, (u64, u64, f64)> = BTreeMap::new();
    for i in insts {
        let (x, y) = at(i.centre);
        let (s, n) = psum.win(x, y, 1);
        let e = cnt.entry(i.master.as_str()).or_default();
        e.0 += 1;
        e.1 += u64::from(region[y * pl.nx + x]);
        e.2 += s / (n as f64 * tile2) * i.area;
    }
    let mut out = Vec::new();
    for (m, (n, hot, exp)) in cnt {
        let o = obs.get(m).copied().unwrap_or(0);
        if n < MASTER_MIN_INSTANCES && (o as f64) < MASTER_MIN_SHARE * located as f64 {
            continue;
        }
        out.push(MasterRow {
            master: m.to_owned(),
            instances: n,
            in_region: hot as f64 / n as f64,
            violations: o,
            per_instance: o as f64 / n as f64,
            observed_over_expected: if exp > 0.0 { o as f64 / exp } else { 0.0 },
        });
    }
    out.sort_by(|a, b| {
        b.observed_over_expected
            .total_cmp(&a.observed_over_expected)
            .then(a.master.cmp(&b.master))
    });
    out
}

// ---------------------------------------------------------------------------------------------
// Instances of the DEF and sizes of the LEF.

/// Reads `instances_out`: per placed instance its master and box in DBU.
pub(crate) fn parse_instances(text: &str) -> Result<Vec<Inst>> {
    let mut lines = text.lines();
    if lines.next() != Some("master\txlo\tylo\txhi\tyhi") {
        bail!("the instance file has no `master xlo ylo xhi yhi` header");
    }
    let mut out = Vec::new();
    for (i, l) in lines.enumerate() {
        let f: Vec<&str> = l.split('\t').collect();
        let c = |k: usize| field::<i64>(&f, k, i + 2);
        let (x0, y0, x1, y1) = (c(1)?, c(2)?, c(3)?, c(4)?);
        out.push(Inst {
            master: f
                .first()
                .context("an instance line has no master")?
                .to_string(),
            centre: [i64::midpoint(x0, x1), i64::midpoint(y0, y1)],
            area: ((x1 - x0) * (y1 - y0)) as f64,
        });
    }
    Ok(out)
}

/// The row site area of a kit in square microns (the `unithd` site of the sky130 HD library,
/// 0.46 by 2.72 um; the `asap7sc7p5t` site, 0.054 by 0.27 um).
pub(crate) fn site_um2(kit: crate::pulp::kit::Kit) -> f64 {
    match kit {
        crate::pulp::kit::Kit::Sky130 => 0.46 * 2.72,
        crate::pulp::kit::Kit::Asap7 | crate::pulp::kit::Kit::Asap7Mvt => 0.054 * 0.27,
    }
}

pub(crate) mod run;

#[cfg(test)]
mod tests;
