//! The parallel pyramid builder.
//!
//! 1. Enumerate the design to rectangles (parallel by row chunks).
//! 2. Fix the world and `zmax`, expand every rectangle to one entry per `zmax` tile it
//!    overlaps and sort the entries on a total key (Morton code of the tile, layer, object, rect).
//! 3. Walk the quadtree depth first. A leaf becomes vector or raster per layer; a parent is built
//!    from its four children (union of vectors, 2x2 downsample of rasters). The top levels fork
//!    in parallel, a subtree runs on one thread.
//!
//! Memory: the leaves, the entries, the compressed blobs, and per running task one chain of
//! at most `zmax` nodes with four children each, every node holding at most five rasters of
//! 64 KiB. So peak is entries + blobs + threads x zmax x 4 x 5 x 64 KiB.
//!
//! Output is identical at any thread count: the sort key is total and sinks merge in child order.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    reason = "tile coordinates are database units (i32) and pixel counts far below 2^52; every cast is bounded by the world side or a tile edge, and the tests pin the extremes"
)]

use std::cell::RefCell;
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use rayon::prelude::*;
use sc_db::Design;

use crate::container::{Entry as DirEntry, Meta, write};
use crate::geometry::{Leaf, enumerate};
use crate::{
    Feature, Layer, MIN_VECTOR_PX, RASTER, RASTER_LEN, TILE_PX, Tile, TileId, World, encode,
};

/// Wall-clock timer for the build report. Its readings go to the report only, never into the archive.
struct Clock(std::time::Instant);

impl Clock {
    #[allow(
        clippy::disallowed_methods,
        reason = "report timing only; never reaches the archive"
    )]
    fn start() -> Self {
        Self(std::time::Instant::now())
    }

    fn elapsed(&self) -> Duration {
        self.0.elapsed()
    }
}

const LAYERS: [Layer; 5] = [
    Layer::Rows,
    Layer::Instances,
    Layer::Pins,
    Layer::IoPins,
    Layer::Blockages,
];
const MAX_ZMAX: u8 = 16;
const MIN_LOG2_SIDE: u8 = 9;
/// Levels above this fork their four children in parallel.
const PAR_LEVELS: u8 = 7;

/// Build options.
#[derive(Clone, Debug)]
pub struct BuildOptions {
    /// Most vector features of one layer in one tile.
    pub feature_cap: usize,
}

impl Default for BuildOptions {
    fn default() -> Self {
        BuildOptions {
            feature_cap: 32_768,
        }
    }
}

/// Tiles of one level.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LevelStats {
    /// The level.
    pub z: u8,
    /// Tiles present.
    pub tiles: u64,
    /// Tiles with at least one raster.
    pub raster_tiles: u64,
    /// Tiles with vectors only.
    pub vector_tiles: u64,
}

/// What a build did.
#[derive(Clone, Debug)]
pub struct BuildReport {
    /// The world.
    pub world: World,
    /// Per level, `0..=zmax`.
    pub levels: Vec<LevelStats>,
    /// Rectangles of the design.
    pub leaves: u64,
    /// Entries after expansion to `zmax` tiles.
    pub entries: u64,
    /// Tiles in the archive.
    pub tiles: u64,
    /// Rasters per layer.
    pub raster_blocks: Vec<(Layer, u64)>,
    /// Bytes of the archive.
    pub total_bytes: u64,
    /// Largest compressed tile.
    pub max_tile_bytes: u64,
    /// 99th percentile of the compressed tile sizes.
    pub p99_tile_bytes: u64,
    /// The feature cap the build used.
    pub feature_cap: usize,
    /// Per layer, the first level that is a vector in every tile.
    pub vector_from: Vec<(Layer, u8)>,
    /// Data without geometry, by name.
    pub notes: Vec<(&'static str, u64)>,
    /// Wall time of the enumeration.
    pub enumerate: Duration,
    /// Wall time of the world, expansion and sort.
    pub bucket: Duration,
    /// Wall time of the tree walk (encoding and downsampling included).
    pub tiles_wall: Duration,
    /// CPU time of the tile encoding (all threads).
    pub encode_cpu: Duration,
    /// CPU time of rasterising and downsampling (all threads).
    pub downsample_cpu: Duration,
    /// Wall time of hashing, sorting and writing.
    pub write: Duration,
    /// Wall time of the whole build.
    pub total: Duration,
}

impl BuildReport {
    /// The notes of the build as diagnostics.
    #[must_use]
    pub fn diagnostics(&self) -> Vec<sc_api::diag::Diagnostic> {
        use crate::codes::{
            TIL0101, TIL0102, TIL0103, TIL0104, TIL0105, TIL0106, TIL0107, TIL0108, TIL0109,
            TIL0110, TIL0111,
        };
        let pl = |n: u64, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
        self.notes
            .iter()
            .filter_map(|&(name, n)| {
                let (code, text) = match name {
                    "no_die" => (TIL0101, "the design has no die: the world covers the features only".to_owned()),
                    "unplaced_instances" => (TIL0102, format!("{} have no geometry", pl(n, "unplaced instance", "unplaced instances"))),
                    "module_instances" => (TIL0103, format!("{} are not drawn: the design is not flat", pl(n, "instance of a module", "instances of modules"))),
                    "missing_master" => (TIL0104, format!("{} no library master", pl(n, "instance has", "instances have"))),
                    "missing_pin_shapes" => (TIL0105, format!("{} no shapes in their master", pl(n, "pin has", "pins have"))),
                    "unplaced_pins" => (TIL0106, format!("{} of unplaced instances have no geometry", pl(n, "pin", "pins"))),
                    "missing_site" => (TIL0107, format!("{} the library does not have", pl(n, "row names a site", "rows name a site"))),
                    "unplaced_io_pins" => (TIL0108, format!("{} unplaced", pl(n, "I/O pin is", "I/O pins are"))),
                    "empty_io_pin_shapes" => (TIL0109, format!("{} an empty shape", pl(n, "I/O pin has", "I/O pins have"))),
                    "coordinate_overflow" => (TIL0110, format!("{} outside the 32-bit coordinate range", pl(n, "shape lies", "shapes lie"))),
                    "zmax_tiles_over_feature_cap" => (
                        TIL0111,
                        format!(
                            "{} at the finest level hold more than {} features of a layer; the largest holds {}",
                            pl(n, "tile", "tiles"),
                            self.feature_cap,
                            self.notes.iter().find(|x| x.0 == "zmax_max_features_in_a_tile").map_or(0, |x| x.1)
                        ),
                    ),
                    _ => return None,
                };
                Some(sc_api::diag::Diagnostic::new(code, text))
            })
            .collect()
    }
}

/// Why a build failed.
#[derive(Debug, thiserror::Error)]
pub enum BuildError {
    /// The output could not be written.
    #[error("cannot write archive: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Clone, Copy)]
struct Item {
    morton: u64,
    layer: u8,
    object: u64,
    rect: [i32; 4],
    aux: u32,
}

impl Item {
    fn key(&self) -> (u64, u8, u64, [i32; 4], u32) {
        (self.morton, self.layer, self.object, self.rect, self.aux)
    }
}

fn spread(v: u32) -> u64 {
    let mut x = u64::from(v) & 0xffff;
    x = (x | (x << 8)) & 0x00ff_00ff;
    x = (x | (x << 4)) & 0x0f0f_0f0f;
    x = (x | (x << 2)) & 0x3333_3333;
    (x | (x << 1)) & 0x5555_5555
}

fn morton(x: u32, y: u32) -> u64 {
    spread(x) | (spread(y) << 1)
}

enum Ln {
    Empty,
    Vector(Vec<Feature>),
    Raster(Vec<Feature>, Box<[u8; RASTER_LEN]>),
}

struct Node {
    layers: [Ln; 5],
    labels: Vec<(u64, String)>,
}

impl Node {
    fn empty() -> Node {
        Node {
            layers: std::array::from_fn(|_| Ln::Empty),
            labels: Vec::new(),
        }
    }
    fn is_empty(&self) -> bool {
        self.labels.is_empty() && self.layers.iter().all(|l| matches!(l, Ln::Empty))
    }
}

#[derive(Default)]
struct Sink {
    blobs: Vec<(TileId, Vec<u8>)>,
    levels: Vec<LevelStats>,
    raster_blocks: [u64; 7],
    encode_ns: u64,
    down_ns: u64,
    over_tiles: u64,
    over_max: u64,
}

impl Sink {
    fn new(zmax: u8) -> Sink {
        Sink {
            levels: (0..=zmax)
                .map(|z| LevelStats {
                    z,
                    ..LevelStats::default()
                })
                .collect(),
            ..Sink::default()
        }
    }
    fn merge(&mut self, o: Sink) {
        self.blobs.extend(o.blobs);
        for (a, b) in self.levels.iter_mut().zip(o.levels) {
            a.tiles += b.tiles;
            a.raster_tiles += b.raster_tiles;
            a.vector_tiles += b.vector_tiles;
        }
        for (a, b) in self.raster_blocks.iter_mut().zip(o.raster_blocks) {
            *a += b;
        }
        self.over_tiles += o.over_tiles;
        self.over_max = self.over_max.max(o.over_max);
        self.encode_ns += o.encode_ns;
        self.down_ns += o.down_ns;
    }
}

struct Ctx<'a> {
    world: World,
    cap: usize,
    design: &'a Design,
    items: &'a [Item],
    /// Per layer slot: the first level that is a vector in every tile (see `decide`).
    vector_from: [u8; 5],
    /// An instance taller than this is a macro (4 rows), drawn as a vector over a raster.
    macro_h: i64,
}

thread_local! {
    static SCRATCH: RefCell<Vec<f32>> = const { RefCell::new(Vec::new()) };
}

/// Coverage of `feats` in the tile `b` (edge `ts`): covered fraction times 255, at least 1 where
/// anything covers.
fn rasterize(feats: &[Feature], b: [i64; 4], ts: i64) -> Box<[u8; RASTER_LEN]> {
    let mut out = crate::zeroed_raster();
    let k = RASTER as f64 / ts as f64;
    SCRATCH.with(|s| {
        let mut acc = s.borrow_mut();
        if acc.len() != RASTER_LEN {
            acc.resize(RASTER_LEN, 0.0);
        }
        let (mut jmin, mut jmax) = (RASTER, 0usize);
        for f in feats {
            let x0 = i64::from(f.rect[0]).max(b[0]);
            let x1 = i64::from(f.rect[2]).min(b[2]);
            let y0 = i64::from(f.rect[1]).max(b[1]);
            let y1 = i64::from(f.rect[3]).min(b[3]);
            if x1 <= x0 || y1 <= y0 {
                continue;
            }
            let (u0, u1) = ((x0 - b[0]) as f64 * k, (x1 - b[0]) as f64 * k);
            let (v0, v1) = ((y0 - b[1]) as f64 * k, (y1 - b[1]) as f64 * k);
            let (i0, i1) = (u0.floor() as usize, (u1.ceil() as usize).min(RASTER));
            let (j0, j1) = (v0.floor() as usize, (v1.ceil() as usize).min(RASTER));
            jmin = jmin.min(j0);
            jmax = jmax.max(j1);
            for j in j0..j1 {
                let cy = v1.min(j as f64 + 1.0) - v0.max(j as f64);
                for i in i0..i1 {
                    let cx = u1.min(i as f64 + 1.0) - u0.max(i as f64);
                    acc[j * RASTER + i] += (cx * cy) as f32;
                }
            }
        }
        for j in jmin..jmax {
            for i in 0..RASTER {
                let a = &mut acc[j * RASTER + i];
                if *a > 0.0 {
                    out[j * RASTER + i] = ((*a * 255.0).round() as u32).clamp(1, 255) as u8;
                    *a = 0.0;
                }
            }
        }
    });
    out
}

/// What stays a vector on top of a raster level, whatever the level: blockages and macros
/// (an instance more than four rows high; the row height is the median instance height).
fn keep_overlay(c: &Ctx<'_>, f: &Feature) -> bool {
    match f.layer {
        Layer::Blockages => true,
        Layer::Instances => i64::from(f.rect[3]) - i64::from(f.rect[1]) > c.macro_h,
        _ => false,
    }
}

fn overlay(c: &Ctx<'_>, mut feats: Vec<Feature>) -> Vec<Feature> {
    feats.retain(|f| keep_overlay(c, f));
    if feats.len() > c.cap {
        feats.clear();
    }
    feats
}

fn child_raster(c: &Ctx<'_>, ln: &Ln, id: TileId) -> Option<Box<[u8; RASTER_LEN]>> {
    match ln {
        Ln::Empty | Ln::Raster(..) => None,
        Ln::Vector(f) => Some(rasterize(f, id.bounds(&c.world), c.world.tile_side(id.z))),
    }
}

fn combine_layer(c: &Ctx<'_>, slot: usize, kids: [&Ln; 4], id: TileId, sink: &mut Sink) -> Ln {
    if kids.iter().all(|k| matches!(k, Ln::Empty)) {
        return Ln::Empty;
    }
    let mut union: Vec<Feature> = Vec::new();
    for k in kids {
        match k {
            Ln::Empty => {}
            Ln::Vector(f) | Ln::Raster(f, _) => union.extend_from_slice(f),
        }
    }
    union.sort_unstable();
    union.dedup();
    // The representation is decided per level and layer for the whole design.
    if id.z >= c.vector_from[slot] {
        return Ln::Vector(union);
    }
    let t = Clock::start();
    let mut out = crate::zeroed_raster();
    let half = RASTER / 2;
    for (ci, k) in kids.iter().enumerate() {
        let (cx, cy) = (ci & 1, ci >> 1);
        let cid = TileId {
            z: id.z + 1,
            x: id.x * 2 + cx as u32,
            y: id.y * 2 + cy as u32,
        };
        let owned;
        let src: &[u8; RASTER_LEN] = match k {
            Ln::Raster(_, r) => r,
            other => match child_raster(c, other, cid) {
                Some(r) => {
                    owned = r;
                    &owned
                }
                None => continue,
            },
        };
        for j in 0..half {
            for i in 0..half {
                let at = (2 * j) * RASTER + 2 * i;
                let s = u32::from(src[at])
                    + u32::from(src[at + 1])
                    + u32::from(src[at + RASTER])
                    + u32::from(src[at + RASTER + 1]);
                out[(cy * half + j) * RASTER + cx * half + i] = ((s + 2) / 4) as u8;
            }
        }
    }
    sink.down_ns += t.elapsed().as_nanos() as u64;
    Ln::Raster(overlay(c, union), out)
}

fn emit(id: TileId, node: &mut Node, sink: &mut Sink) {
    let mut tile = Tile {
        id,
        vectors: Vec::new(),
        rasters: Vec::new(),
        labels: std::mem::take(&mut node.labels),
    };
    for (layer, ln) in LAYERS.iter().zip(node.layers.iter_mut()) {
        match std::mem::replace(ln, Ln::Empty) {
            Ln::Empty => {}
            Ln::Vector(f) => tile.vectors.push((*layer, f)),
            Ln::Raster(f, r) => {
                if !f.is_empty() {
                    tile.vectors.push((*layer, f));
                }
                tile.rasters.push((*layer, r));
            }
        }
    }
    let t = Clock::start();
    let blob = encode(&tile);
    sink.encode_ns += t.elapsed().as_nanos() as u64;
    let level = &mut sink.levels[usize::from(id.z)];
    level.tiles += 1;
    if tile.rasters.is_empty() {
        level.vector_tiles += 1;
    } else {
        level.raster_tiles += 1;
    }
    for (layer, _) in &tile.rasters {
        sink.raster_blocks[*layer as usize] += 1;
    }
    sink.blobs.push((id, blob));
    // The parent still needs the vectors and rasters.
    for (layer, ln) in LAYERS.iter().zip(node.layers.iter_mut()) {
        let v = tile
            .vectors
            .iter()
            .position(|(l, _)| l == layer)
            .map(|p| tile.vectors.swap_remove(p).1);
        let r = tile
            .rasters
            .iter()
            .position(|(l, _)| l == layer)
            .map(|p| tile.rasters.swap_remove(p).1);
        *ln = match (v, r) {
            (None, None) => Ln::Empty,
            (Some(f), None) => Ln::Vector(f),
            (f, Some(r)) => Ln::Raster(f.unwrap_or_default(), r),
        };
    }
}

fn leaf(c: &Ctx<'_>, _id: TileId, items: &[Item], sink: &mut Sink) -> Node {
    let mut node = Node::empty();
    let mut at = 0;
    while at < items.len() {
        let tag = items[at].layer;
        let end = at + items[at..].iter().take_while(|i| i.layer == tag).count();
        let group = &items[at..end];
        at = end;
        if tag == Layer::Labels as u8 {
            node.labels = group
                .iter()
                .map(|i| (i.object, c.design.names.get(i.aux).to_string()))
                .collect();
            continue;
        }
        let Some(slot) = LAYERS.iter().position(|l| *l as u8 == tag) else {
            continue;
        };
        let layer = LAYERS[slot];
        let feats: Vec<Feature> = group
            .iter()
            .map(|i| Feature {
                layer,
                object: i.object,
                rect: i.rect,
            })
            .collect();
        let t = Clock::start();
        if feats.len() > c.cap {
            sink.over_tiles += 1;
            sink.over_max = sink.over_max.max(feats.len() as u64);
        }
        node.layers[slot] = if feats.is_empty() {
            Ln::Empty
        } else {
            Ln::Vector(feats)
        };
        // Rasterising is part of the downsample cost line only for parents; keep leaves apart.
        let _ = t;
    }
    node
}

fn walk(c: &Ctx<'_>, id: TileId, items: &[Item], sink: &mut Sink) -> Node {
    if items.is_empty() {
        return Node::empty();
    }
    let zmax = c.world.zmax;
    let mut node = if id.z == zmax {
        leaf(c, id, items, sink)
    } else {
        let shift = 2 * u32::from(zmax - id.z - 1);
        let digit = |i: &Item| ((i.morton >> shift) & 3) as u8;
        let mut cuts = [0usize; 5];
        for d in 1..4u8 {
            cuts[usize::from(d)] = items.partition_point(|i| digit(i) < d);
        }
        cuts[4] = items.len();
        let child = |d: usize| TileId {
            z: id.z + 1,
            x: id.x * 2 + (d & 1) as u32,
            y: id.y * 2 + (d >> 1) as u32,
        };
        let slice = |d: usize| &items[cuts[d]..cuts[d + 1]];
        let run = |d: usize, s: &mut Sink| walk(c, child(d), slice(d), s);
        let kids: [Node; 4] = if id.z < PAR_LEVELS {
            let mk = || Sink::new(zmax);
            let ((a, b), (cc, dd)) = rayon::join(
                || {
                    rayon::join(
                        || {
                            let mut s = mk();
                            (run(0, &mut s), s)
                        },
                        || {
                            let mut s = mk();
                            (run(1, &mut s), s)
                        },
                    )
                },
                || {
                    rayon::join(
                        || {
                            let mut s = mk();
                            (run(2, &mut s), s)
                        },
                        || {
                            let mut s = mk();
                            (run(3, &mut s), s)
                        },
                    )
                },
            );
            let mut nodes = Vec::with_capacity(4);
            for (n, s) in [a, b, cc, dd] {
                sink.merge(s);
                nodes.push(n);
            }
            match <[Node; 4]>::try_from(nodes) {
                Ok(k) => k,
                Err(_) => return Node::empty(),
            }
        } else {
            [run(0, sink), run(1, sink), run(2, sink), run(3, sink)]
        };
        let mut node = Node::empty();
        for slot in 0..5 {
            node.layers[slot] = combine_layer(
                c,
                slot,
                [
                    &kids[0].layers[slot],
                    &kids[1].layers[slot],
                    &kids[2].layers[slot],
                    &kids[3].layers[slot],
                ],
                id,
                sink,
            );
        }
        node
    };
    if !node.is_empty() {
        emit(id, &mut node, sink);
    }
    node
}

fn world_of(d: &Design, leaves: &[Leaf]) -> (World, i64) {
    let init = [i64::MAX, i64::MAX, i64::MIN, i64::MIN];
    let merge = |a: [i64; 4], b: [i64; 4]| {
        [
            a[0].min(b[0]),
            a[1].min(b[1]),
            a[2].max(b[2]),
            a[3].max(b[3]),
        ]
    };
    let mut bbox = sc_kernel::reduce::tree_reduce(
        leaves,
        sc_kernel::reduce::GRAIN,
        |chunk| {
            chunk
                .iter()
                .fold(init, |acc, l| merge(acc, l.rect.map(i64::from)))
        },
        merge,
    )
    .unwrap_or(init);
    if let Some(die) = d.die {
        bbox = merge(
            bbox,
            [die.lo.x, die.lo.y, die.hi.x, die.hi.y].map(i64::from),
        );
    }
    if bbox[0] == i64::MAX {
        return (
            World {
                origin: [0, 0],
                log2_side: MIN_LOG2_SIDE,
                zmax: 0,
            },
            1,
        );
    }
    let extent = (bbox[2] - bbox[0]).max(bbox[3] - bbox[1]).max(1);
    let mut log2_side = MIN_LOG2_SIDE;
    while (1i64 << log2_side) < extent {
        log2_side += 1;
    }
    let mut heights: Vec<i32> = leaves
        .iter()
        .filter(|l| l.layer == Layer::Instances)
        .map(|l| l.rect[3] - l.rect[1])
        .collect();
    let cap = MAX_ZMAX.min(log2_side);
    let mut median_h = 1i64;
    let zmax = if heights.is_empty() {
        cap.min(6)
    } else {
        let mid = heights.len() / 2;
        let median = i64::from(*heights.select_nth_unstable(mid).1).max(1);
        median_h = median;
        let side = 1i64 << log2_side;
        // smallest z with median * TILE_PX * 2^z / side >= 16
        let mut z = 0u8;
        while z < cap && (median * TILE_PX) << z < 16 * side {
            z += 1;
        }
        z
    };
    (
        World {
            // The box minimum fits i32 because every leaf and the die do.
            origin: [bbox[0] as i32, bbox[1] as i32],
            log2_side,
            zmax,
        },
        median_h,
    )
}

/// The `zmax` tile span `[tx0, ty0, tx1, ty1]` of a leaf (inclusive).
fn span(w: &World, leaf: &Leaf) -> [u32; 4] {
    let ts = w.tile_side(w.zmax);
    let n = (1i64 << w.zmax) - 1;
    let tile =
        |v: i64, axis: usize| ((v - i64::from(w.origin[axis])).div_euclid(ts)).clamp(0, n) as u32;
    let r = leaf.rect.map(i64::from);
    [
        tile(r[0], 0),
        tile(r[1], 1),
        tile(r[2].max(r[0] + 1) - 1, 0),
        tile(r[3].max(r[1] + 1) - 1, 1),
    ]
}

/// The number of items `expand` writes for a leaf.
fn expanded_len(w: &World, leaf: &Leaf) -> usize {
    let [tx0, ty0, tx1, ty1] = span(w, leaf);
    let tiles = (tx1 - tx0 + 1) as usize * (ty1 - ty0 + 1) as usize;
    tiles + usize::from(leaf.layer == Layer::Instances)
}

/// Writes the items of a leaf into `out`, which has exactly `expanded_len` slots.
fn expand(w: &World, leaf: &Leaf, out: &mut [Item]) {
    let [tx0, ty0, tx1, ty1] = span(w, leaf);
    let mut slots = out.iter_mut();
    for ty in ty0..=ty1 {
        for tx in tx0..=tx1 {
            if let Some(slot) = slots.next() {
                *slot = Item {
                    morton: morton(tx, ty),
                    layer: leaf.layer as u8,
                    object: leaf.object,
                    rect: leaf.rect,
                    aux: u32::MAX,
                };
            }
        }
    }
    if leaf.layer == Layer::Instances
        && let Some(slot) = slots.next()
    {
        *slot = Item {
            morton: morton(tx0, ty0),
            layer: Layer::Labels as u8,
            object: leaf.object,
            rect: leaf.rect,
            aux: leaf.name,
        };
    }
}

/// Pass 1 state of one layer in a node.
enum Cn {
    Empty,
    Vec(Vec<Feature>),
    /// This level cannot be a vector (too small features or too many).
    Raster,
}

struct Pass1<'a> {
    c: &'a Ctx<'a>,
    /// First level at which a feature of the layer is at least `MIN_VECTOR_PX` across, by slot.
    size_level: [u8; 5],
    /// `forced[z][slot]`: some tile of level `z` cannot be a vector for this layer.
    forced: Vec<[AtomicBool; 5]>,
}

fn split(items: &[Item], z: u8, zmax: u8) -> [&[Item]; 4] {
    let shift = 2 * u32::from(zmax - z - 1);
    let digit = |i: &Item| ((i.morton >> shift) & 3) as u8;
    let mut cuts = [0usize; 5];
    for d in 1..4u8 {
        cuts[usize::from(d)] = items.partition_point(|i| digit(i) < d);
    }
    cuts[4] = items.len();
    std::array::from_fn(|d| &items[cuts[d]..cuts[d + 1]])
}

#[allow(
    clippy::many_single_char_names,
    reason = "z, x, y and the pass names are the grid terms"
)]
fn pass1(p: &Pass1<'_>, z: u8, items: &[Item]) -> [Cn; 5] {
    let zmax = p.c.world.zmax;
    if items.is_empty() {
        return std::array::from_fn(|_| Cn::Empty);
    }
    if z == zmax {
        let mut out: [Cn; 5] = std::array::from_fn(|_| Cn::Empty);
        let mut at = 0;
        while at < items.len() {
            let tag = items[at].layer;
            let end = at + items[at..].iter().take_while(|i| i.layer == tag).count();
            let group = &items[at..end];
            at = end;
            let Some(slot) = LAYERS.iter().position(|l| *l as u8 == tag) else {
                continue;
            };
            out[slot] = if p.size_level[slot] >= zmax || group.len() > p.c.cap {
                // The parent will be a raster anyway; no list needed.
                Cn::Raster
            } else {
                Cn::Vec(
                    group
                        .iter()
                        .map(|i| Feature {
                            layer: LAYERS[slot],
                            object: i.object,
                            rect: i.rect,
                        })
                        .collect(),
                )
            };
        }
        return out;
    }
    let parts = split(items, z, zmax);
    let kids: [[Cn; 5]; 4] = if z < PAR_LEVELS {
        let ((a, b), (c, d)) = rayon::join(
            || rayon::join(|| pass1(p, z + 1, parts[0]), || pass1(p, z + 1, parts[1])),
            || rayon::join(|| pass1(p, z + 1, parts[2]), || pass1(p, z + 1, parts[3])),
        );
        [a, b, c, d]
    } else {
        [
            pass1(p, z + 1, parts[0]),
            pass1(p, z + 1, parts[1]),
            pass1(p, z + 1, parts[2]),
            pass1(p, z + 1, parts[3]),
        ]
    };
    std::array::from_fn(|slot| {
        if kids.iter().all(|k| matches!(k[slot], Cn::Empty)) {
            return Cn::Empty;
        }
        let force = || {
            p.forced[usize::from(z)][slot].store(true, Ordering::Relaxed);
            Cn::Raster
        };
        if z < p.size_level[slot] || kids.iter().any(|k| matches!(k[slot], Cn::Raster)) {
            return force();
        }
        let mut union: Vec<Feature> = Vec::new();
        for k in &kids {
            if let Cn::Vec(f) = &k[slot] {
                union.extend_from_slice(f);
            }
        }
        union.sort_unstable();
        union.dedup();
        if union.len() > p.c.cap {
            return force();
        }
        Cn::Vec(union)
    })
}

/// Decides, per layer, the first level that is a vector in every tile.
///
/// A level is a vector for a layer only if in every tile of the level all its features are at
/// least `MIN_VECTOR_PX` across and the count is at most the cap; otherwise it is a raster in
/// every tile. Both conditions only get worse towards the root, so the vector levels of a layer
/// are `vector_from..=zmax`. The finest level is always a vector.
fn decide(c: &Ctx<'_>, min_dim: [i64; 5]) -> [u8; 5] {
    let zmax = c.world.zmax;
    let size_level: [u8; 5] = std::array::from_fn(|slot| {
        if min_dim[slot] == i64::MAX {
            return 0;
        }
        (0..=zmax)
            .find(|z| min_dim[slot] * TILE_PX >= MIN_VECTOR_PX * c.world.tile_side(*z))
            .unwrap_or(zmax)
    });
    let p = Pass1 {
        c,
        size_level,
        forced: (0..=zmax)
            .map(|_| std::array::from_fn(|_| AtomicBool::new(false)))
            .collect(),
    };
    let _ = pass1(&p, 0, c.items);
    std::array::from_fn(|slot| {
        (0..zmax)
            .rev()
            .find(|z| p.forced[usize::from(*z)][slot].load(Ordering::Relaxed))
            .map_or(0, |z| z + 1)
    })
}

/// The content id: blake3 over the header fields and every tile of the directory, in directory
/// order, with its address, length and hash. Two archives have the same id exactly when they
/// have the same tiles at the same addresses.
fn content_id(meta: &Meta, entries: &[DirEntry]) -> [u8; 32] {
    let mut h = blake3::Hasher::new();
    h.update(b"sctiles-v0");
    for v in meta.world.origin {
        h.update(&v.to_le_bytes());
    }
    h.update(&[meta.world.log2_side, meta.world.zmax]);
    match meta.die {
        Some(d) => {
            h.update(&[1]);
            for v in d {
                h.update(&v.to_le_bytes());
            }
        }
        None => {
            h.update(&[0]);
        }
    }
    h.update(&[meta.layers.len() as u8]);
    for l in &meta.layers {
        h.update(&[*l as u8]);
    }
    h.update(&(entries.len() as u64).to_le_bytes());
    for e in entries {
        h.update(&[e.id.z]);
        h.update(&e.id.x.to_le_bytes());
        h.update(&e.id.y.to_le_bytes());
        h.update(&e.len.to_le_bytes());
        h.update(&e.hash);
    }
    *h.finalize().as_bytes()
}

/// Builds the pyramid of `design` and writes the archive to `out`. Runs on the current rayon pool.
///
/// # Errors
/// `Io` when writing fails.
#[allow(
    clippy::too_many_lines,
    reason = "the passes are one linear pipeline with a timer each"
)]
pub fn build(
    design: &Design,
    out: &mut impl Write,
    opts: &BuildOptions,
) -> Result<BuildReport, BuildError> {
    let start = Clock::start();
    let t = Clock::start();
    let (leaves, notes) = enumerate(design);
    let enumerate_time = t.elapsed();

    let t = Clock::start();
    let (world, median_h) = world_of(design, &leaves);
    let min_dim = leaves.iter().fold([i64::MAX; 5], |mut a, l| {
        if let Some(s) = LAYERS.iter().position(|x| *x == l.layer) {
            a[s] = a[s].min(i64::from(
                (l.rect[2] - l.rect[0]).min(l.rect[3] - l.rect[1]),
            ));
        }
        a
    });
    // Count, then fill: one allocation of exactly the final size, written in place by chunk.
    let chunk = 1 << 14;
    let counts: Vec<usize> = leaves
        .par_chunks(chunk)
        .map(|c| c.iter().map(|l| expanded_len(&world, l)).sum())
        .collect();
    let mut items = vec![
        Item {
            morton: 0,
            layer: 0,
            object: 0,
            rect: [0; 4],
            aux: 0,
        };
        counts.iter().sum()
    ];
    let mut slices: Vec<&mut [Item]> = Vec::with_capacity(counts.len());
    let mut rest = items.as_mut_slice();
    for n in &counts {
        let (head, tail) = rest.split_at_mut(*n);
        slices.push(head);
        rest = tail;
    }
    slices
        .par_iter_mut()
        .zip(leaves.par_chunks(chunk))
        .for_each(|(out, ls)| {
            let mut at = 0;
            for l in ls {
                let n = expanded_len(&world, l);
                expand(&world, l, &mut out[at..at + n]);
                at += n;
            }
        });
    let n_leaves = leaves.len() as u64;
    drop(leaves);
    // The key is the whole item, so equal keys are equal items: the order is the same at any
    // thread count, and the unstable sort needs no second buffer of the size of `items`.
    #[allow(
        clippy::disallowed_methods,
        reason = "the key is the whole item, so the sorted order does not depend on how ties would move"
    )]
    items.par_sort_unstable_by_key(Item::key);
    let bucket = t.elapsed();

    let t = Clock::start();
    let mut ctx = Ctx {
        world,
        cap: opts.feature_cap,
        design,
        items: &items,
        vector_from: [world.zmax; 5],
        macro_h: 4 * median_h,
    };
    ctx.vector_from = decide(&ctx, min_dim);
    let mut sink = Sink::new(world.zmax);
    let root = walk(&ctx, TileId { z: 0, x: 0, y: 0 }, ctx.items, &mut sink);
    drop(root);
    let tiles_wall = t.elapsed();

    let t = Clock::start();
    let mut blobs = std::mem::take(&mut sink.blobs);
    sc_kernel::sort::sort_by_key(&mut blobs, |b| b.0);
    let hashes: Vec<[u8; 16]> = blobs
        .par_iter()
        .map(|(_, b)| {
            let h = blake3::hash(b);
            let mut o = [0u8; 16];
            o.copy_from_slice(&h.as_bytes()[..16]);
            o
        })
        .collect();
    let mut sizes: Vec<u64> = blobs.iter().map(|b| b.1.len() as u64).collect();
    sizes.sort_unstable();
    let max_tile_bytes = sizes.last().copied().unwrap_or(0);
    let p99_tile_bytes = if sizes.is_empty() {
        0
    } else {
        sizes[(sizes.len() * 99).div_ceil(100) - 1]
    };
    let entries: Vec<DirEntry> = blobs
        .iter()
        .zip(&hashes)
        .map(|((id, b), h)| DirEntry {
            id: *id,
            len: u32::try_from(b.len()).unwrap_or(u32::MAX),
            hash: *h,
        })
        .collect();
    let mut meta = Meta {
        content_id: [0; 32],
        world,
        die: design.die.map(|d| [d.lo.x, d.lo.y, d.hi.x, d.hi.y]),
        layers: LAYERS.to_vec(),
        tile_count: entries.len() as u64,
    };
    meta.content_id = content_id(&meta, &entries);
    let total_bytes: u64 = sizes.iter().sum::<u64>()
        + (entries.len() * crate::container::ENTRY + crate::container::HEADER) as u64;
    let payload: Vec<Vec<u8>> = blobs.into_iter().map(|b| b.1).collect();
    write(out, &meta, &entries, &payload)?;
    let write_time = t.elapsed();

    Ok(BuildReport {
        world,
        levels: sink.levels.clone(),
        leaves: n_leaves,
        entries: items.len() as u64,
        tiles: entries.len() as u64,
        raster_blocks: LAYERS
            .iter()
            .map(|l| (*l, sink.raster_blocks[*l as usize]))
            .collect(),
        total_bytes,
        max_tile_bytes,
        p99_tile_bytes,
        notes: {
            let mut n = notes.list();
            if sink.over_tiles > 0 {
                n.push(("zmax_tiles_over_feature_cap", sink.over_tiles));
                n.push(("zmax_max_features_in_a_tile", sink.over_max));
            }
            n
        },
        feature_cap: opts.feature_cap,
        vector_from: ctx
            .vector_from
            .iter()
            .zip(LAYERS)
            .map(|(z, l)| (l, *z))
            .collect(),
        enumerate: enumerate_time,
        bucket,
        tiles_wall,
        encode_cpu: Duration::from_nanos(sink.encode_ns),
        downsample_cpu: Duration::from_nanos(sink.down_ns),
        write: write_time,
        total: start.elapsed(),
    })
}
