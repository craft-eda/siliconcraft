//! The parallel pyramid builder.
//!
//! 1. Enumerate the design to rectangles (parallel by chunks of each table).
//! 2. Fix the world and `zmax`, expand every rectangle to one entry per `zmax` tile it
//!    overlaps and sort the entries on a total key (Morton code of the tile, layer, object, rect).
//!    The layers are the distinct layers of the rectangles, in order; an entry names its layer by
//!    that index. When a tile holds more rectangles of a layer than the cap, `zmax` grows to the
//!    level that the ratio of the largest tile to the cap asks for (within the entry budget) and
//!    this step is done again, while each level lowers the largest tile, up to the hard limit.
//! 3. Walk the quadtree depth first. A leaf becomes vector or raster per layer; a parent is built
//!    from its four children (union of vectors, 2x2 downsample of rasters). The top levels fork
//!    in parallel, a subtree runs on one thread.
//!
//! Memory: the leaves, the entries, the compressed blobs, and per running task one chain of
//! at most `zmax` nodes with four children each, every node holding at most one raster of
//! 64 KiB per layer. So peak is entries + blobs + threads x zmax x 4 x layers x 64 KiB.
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
use sc_api::diag::Diagnostic;
use sc_db::Design;

use crate::container::{Entry as DirEntry, Meta, Note, write};
use crate::geometry::{Leaf, enumerate, tech_table};
use crate::{
    Feature, Kind, Layer, MIN_VECTOR_PX, RASTER, RASTER_LEN, TILE_PX, TechLayer, Tile, TileId,
    World, encode,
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

/// The slot of the instance names in an item; they are not a layer of the archive.
const LABEL_SLOT: u16 = u16::MAX;
/// The finest level is at most this deep: the Morton code of a tile has 16 bits per axis.
const MAX_ZMAX: u8 = 16;
/// The entries of the finest level may be this many per rectangle (labels count as rectangles),
/// at least [`MIN_ENTRY_BUDGET`]: deepening stops before a level that would need more. An entry
/// is 48 bytes, so the item array stays below `max(4 x rectangles, 16 Mi) x 48` bytes, and only
/// one array is alive at a time.
const ENTRIES_PER_LEAF: u64 = 4;
const MIN_ENTRY_BUDGET: u64 = 1 << 24;
const MIN_LOG2_SIDE: u8 = 9;
/// Levels above this fork their four children in parallel.
const PAR_LEVELS: u8 = 7;

/// Build options.
#[derive(Clone, Debug)]
pub struct BuildOptions {
    /// Most vector features of one layer in one tile.
    pub feature_cap: usize,
    /// The floor of the entry budget of the deepening of the finest level (the budget is the
    /// larger of this and four entries per rectangle).
    pub min_entry_budget: u64,
}

impl Default for BuildOptions {
    fn default() -> Self {
        BuildOptions {
            feature_cap: 32_768,
            min_entry_budget: MIN_ENTRY_BUDGET,
        }
    }
}

/// Tiles of one level.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LevelStats {
    /// The level.
    pub z: u8,
    /// Blobs present: one per group of each tile.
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
    /// The layers of the archive, in the order of its layer table.
    pub layers: Vec<Layer>,
    /// The technology layers of the archive.
    pub tech: Vec<TechLayer>,
    /// Rectangles of the design per kind (the kinds that have any).
    pub rects: Vec<(Kind, u64)>,
    /// The level the finest level started at, before dense tiles deepened it.
    pub zmax_start: u8,
    /// How many times the entries were built again at a deeper level.
    pub deepen_steps: u32,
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
    pub fn diagnostics(&self) -> Vec<Diagnostic> {
        diagnostics(&self.notes, self.feature_cap)
    }
}

/// The counts of a build (`BuildReport::notes`) as diagnostics.
fn diagnostics(counts: &[(&'static str, u64)], feature_cap: usize) -> Vec<Diagnostic> {
    use crate::codes::{
        TIL0101, TIL0102, TIL0103, TIL0104, TIL0105, TIL0106, TIL0107, TIL0108, TIL0109, TIL0110,
        TIL0111, TIL0112, TIL0113, TIL0114, TIL0115, TIL0116, TIL0117, TIL0121, TIL0122,
    };
    let pl = |n: u64, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    counts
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
                "virtual_segments" => (TIL0112, format!("{} no metal and are not drawn", pl(n, "virtual segment has", "virtual segments have"))),
                "unknown_layer_shapes" => (TIL0113, format!("{} on a layer the library does not list; the layer is named by its index", pl(n, "shape lies", "shapes lie"))),
                "vias_without_shapes" => (TIL0114, format!("{} no rectangles and are not drawn", pl(n, "via has", "vias have"))),
                "vias_without_definition" => (TIL0116, format!("{} a definition that does not exist and are not drawn", pl(n, "via names", "vias name"))),
                "vias_without_cut" => (TIL0121, format!("{} no cut layer, so {} not drawn", pl(n, "via has", "vias have"), if n == 1 { "it is" } else { "they are" })),
                "via_enclosures_off_the_cut" => (TIL0122, format!("{} on a layer that is not next to the cut; the side of the cut decides", pl(n, "via rectangle lies", "via rectangles lie"))),
                "zmax_budget_stop" => (TIL0117, format!("the finest level was not deepened further: the next level needs {n} entries, over the entry budget")),
                "zmax_deepened_by" => (TIL0115, format!("the finest level is {n} levels deeper than the instances need, so that no tile holds more than {feature_cap} features of a layer")),
                "zmax_tiles_over_feature_cap" => (
                    TIL0111,
                    format!(
                        "{} at the finest level hold more than {feature_cap} features of a layer; the largest holds {}",
                        pl(n, "tile", "tiles"),
                        counts.iter().find(|x| x.0 == "zmax_max_features_in_a_tile").map_or(0, |x| x.1)
                    ),
                ),
                _ => return None,
            };
            Some(Diagnostic::new(code, text))
        })
        .collect()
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
    layer: u16,
    object: u64,
    rect: [i32; 4],
    aux: u32,
}

impl Item {
    fn key(&self) -> (u64, u16, u64, [i32; 4], u32) {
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
    layers: Vec<Ln>,
    labels: Vec<(u64, String)>,
}

impl Node {
    fn empty(n: usize) -> Node {
        Node {
            layers: (0..n).map(|_| Ln::Empty).collect(),
            labels: Vec::new(),
        }
    }
    fn is_empty(&self) -> bool {
        self.labels.is_empty() && self.layers.iter().all(|l| matches!(l, Ln::Empty))
    }
}

#[derive(Default)]
struct Sink {
    blobs: Vec<(TileId, u16, Vec<u8>)>,
    levels: Vec<LevelStats>,
    raster_blocks: Vec<u64>,
    encode_ns: u64,
    down_ns: u64,
    over_tiles: u64,
    over_max: u64,
}

impl Sink {
    fn new(zmax: u8, layers: usize) -> Sink {
        Sink {
            raster_blocks: vec![0; layers],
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
    /// The layers of the archive; a slot is an index into this.
    layers: &'a [Layer],
    /// Per layer slot: the first level that is a vector in every tile (see `decide`).
    vector_from: Vec<u8>,
    /// An instance taller than this is a macro (4 rows), drawn as a vector over a raster.
    macro_h: i64,
    /// The object ids of the macros, ascending: their names are labelled at every level.
    macros: Vec<u64>,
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

/// What stays a vector on top of a raster level, whatever the level: blockages, macros and I/O cells
/// (an instance more than four rows high; the row height is the median instance height).
fn keep_overlay(c: &Ctx<'_>, f: &Feature) -> bool {
    match f.layer.kind {
        Kind::Blockages | Kind::Macros | Kind::IoCells => true,
        Kind::Instances => i64::from(f.rect[3]) - i64::from(f.rect[1]) > c.macro_h,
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

/// Encodes the node as one blob per group: the placement layers (and the labels), or one
/// technology layer. The parent still needs the vectors and the rasters at full precision (the
/// tile holds them at 4 bits), so they go back into the node.
fn emit(ctx: &Ctx<'_>, id: TileId, node: &mut Node, sink: &mut Sink) {
    let mut tiles: Vec<(u16, Tile)> = Vec::new();
    let mut full: Vec<(Layer, Box<[u8; RASTER_LEN]>)> = Vec::new();
    let slot_of_group = |tiles: &mut Vec<(u16, Tile)>, g: u16| -> usize {
        if let Some(i) = tiles.iter().position(|t| t.0 == g) {
            return i;
        }
        tiles.push((
            g,
            Tile {
                id,
                vectors: Vec::new(),
                rasters: Vec::new(),
                labels: Vec::new(),
            },
        ));
        tiles.len() - 1
    };
    if !node.labels.is_empty() {
        let i = slot_of_group(&mut tiles, crate::PLACEMENT);
        tiles[i].1.labels = std::mem::take(&mut node.labels);
    }
    for (layer, ln) in ctx.layers.iter().zip(node.layers.iter_mut()) {
        let ln = std::mem::replace(ln, Ln::Empty);
        if matches!(ln, Ln::Empty) {
            continue;
        }
        let i = slot_of_group(&mut tiles, layer.group());
        let tile = &mut tiles[i].1;
        match ln {
            Ln::Empty => {}
            Ln::Vector(f) => tile.vectors.push((*layer, f)),
            Ln::Raster(f, r) => {
                if !f.is_empty() {
                    tile.vectors.push((*layer, f));
                }
                tile.rasters
                    .push((*layer, crate::Raster::from_coverage(&r)));
                full.push((*layer, r));
            }
        }
    }
    tiles.sort_by_key(|t| t.0);
    for (group, tile) in &tiles {
        let t = Clock::start();
        let blob = encode(tile);
        sink.encode_ns += t.elapsed().as_nanos() as u64;
        let level = &mut sink.levels[usize::from(id.z)];
        level.tiles += 1;
        if tile.rasters.is_empty() {
            level.vector_tiles += 1;
        } else {
            level.raster_tiles += 1;
        }
        for (layer, _) in &tile.rasters {
            if let Ok(slot) = ctx.layers.binary_search(layer) {
                sink.raster_blocks[slot] += 1;
            }
        }
        sink.blobs.push((id, *group, blob));
    }
    node.labels = tiles
        .iter_mut()
        .find(|t| t.0 == crate::PLACEMENT)
        .map(|t| std::mem::take(&mut t.1.labels))
        .unwrap_or_default();
    for (layer, ln) in ctx.layers.iter().zip(node.layers.iter_mut()) {
        let Some((_, tile)) = tiles.iter_mut().find(|t| t.0 == layer.group()) else {
            continue;
        };
        let v = tile
            .vectors
            .iter()
            .position(|(l, _)| l == layer)
            .map(|p| tile.vectors.swap_remove(p).1);
        let r = full
            .iter()
            .position(|(l, _)| l == layer)
            .map(|p| full.swap_remove(p).1);
        *ln = match (v, r) {
            (None, None) => Ln::Empty,
            (Some(f), None) => Ln::Vector(f),
            (f, Some(r)) => Ln::Raster(f.unwrap_or_default(), r),
        };
    }
}

fn leaf(c: &Ctx<'_>, _id: TileId, items: &[Item], sink: &mut Sink) -> Node {
    let mut node = Node::empty(c.layers.len());
    let mut at = 0;
    while at < items.len() {
        let tag = items[at].layer;
        let end = at + items[at..].iter().take_while(|i| i.layer == tag).count();
        let group = &items[at..end];
        at = end;
        if tag == LABEL_SLOT {
            node.labels = group
                .iter()
                .map(|i| (i.object, c.design.names.get(i.aux).to_string()))
                .collect();
            continue;
        }
        let slot = usize::from(tag);
        let Some(&layer) = c.layers.get(slot) else {
            continue;
        };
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
        return Node::empty(c.layers.len());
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
            let mk = || Sink::new(zmax, c.layers.len());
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
                Err(_) => return Node::empty(c.layers.len()),
            }
        } else {
            [run(0, sink), run(1, sink), run(2, sink), run(3, sink)]
        };
        let mut node = Node::empty(c.layers.len());
        for slot in 0..c.layers.len() {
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
        // The name of a macro is in every tile it touches, at every level: a tile has the names
        // of the macros it overlaps, once each: bounded by the number of macros that overlap the
        // tile (and, at the finest level, by the entry budget that counts the label items).
        // Macros are vectors at the levels where a client labels them.
        if !c.macros.is_empty() {
            let mut labels: Vec<(u64, String)> = kids
                .iter()
                .flat_map(|k| k.labels.iter())
                .filter(|(object, _)| c.macros.binary_search(object).is_ok())
                .cloned()
                .collect();
            labels.sort_by_key(|l| l.0);
            labels.dedup_by_key(|l| l.0);
            node.labels = labels;
        }
        node
    };
    if !node.is_empty() {
        emit(c, id, &mut node, sink);
    }
    node
}

/// One entry per `zmax` tile of every rectangle, plus one label entry per instance, sorted on
/// the total key. Count, then fill: one allocation of exactly the final size.
fn make_items(world: &World, leaves: &[Leaf], layers: &[Layer]) -> Vec<Item> {
    let chunk = 1 << 14;
    let counts: Vec<usize> = leaves
        .par_chunks(chunk)
        .map(|c| c.iter().map(|l| expanded_len(world, l)).sum())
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
                let n = expanded_len(world, l);
                let slot = slot_of(layers, l.layer);
                expand(world, l, slot, &mut out[at..at + n]);
                at += n;
            }
        });
    // The key is the whole item, so equal keys are equal items: the order is the same at any
    // thread count, and the unstable sort needs no second buffer of the size of `items`.
    #[allow(
        clippy::disallowed_methods,
        reason = "the key is the whole item, so the sorted order does not depend on how ties would move"
    )]
    items.par_sort_unstable_by_key(Item::key);
    items
}

/// How far to deepen.
#[derive(Debug, PartialEq, Eq)]
struct Target {
    /// The level to build next (the current one when the budget forbids any deeper).
    level: u8,
    /// The entries the level after the current one would need, when it is over the budget.
    next_entries: u64,
}

/// The entries of the finest level at `world.zmax`: the sum of the tiles every rectangle covers.
fn entry_count(world: &World, leaves: &[Leaf]) -> u64 {
    sc_kernel::reduce::tree_reduce(
        leaves,
        sc_kernel::reduce::GRAIN,
        |chunk| {
            chunk
                .iter()
                .map(|l| expanded_len(world, l) as u64)
                .sum::<u64>()
        },
        |a, b| a + b,
    )
    .unwrap_or(0)
}

/// The level to deepen to from the ratio of the largest tile (`most` rectangles of a layer) to
/// the cap: a tile of the next level holds about a quarter, so the levels are the smallest `k`
/// with `cap x 4^k >= most` (at least one), within `limit`, and then the deepest of them whose
/// entries fit the budget. Clustered shapes may need more: the caller goes on from there.
fn target_level(
    world: &World,
    leaves: &[Leaf],
    most: usize,
    cap: usize,
    limit: u8,
    budget: u64,
) -> Target {
    let mut k = 1u8;
    while k < limit - world.zmax && (cap as u128) << (2 * u32::from(k)) < most as u128 {
        k += 1;
    }
    let mut level = world.zmax + k.min(limit - world.zmax);
    let mut next_entries = 0;
    while level > world.zmax {
        let n = entry_count(
            &World {
                zmax: level,
                ..*world
            },
            leaves,
        );
        if n <= budget {
            return Target {
                level,
                next_entries: 0,
            };
        }
        if level == world.zmax + 1 {
            next_entries = n;
        }
        level -= 1;
    }
    Target {
        level,
        next_entries,
    }
}

/// The most entries of one layer in one tile (labels are not features).
fn most_in_a_tile(items: &[Item]) -> usize {
    let (mut best, mut run) = (0usize, 0usize);
    let mut prev = (u64::MAX, u16::MAX);
    for i in items {
        if i.layer == LABEL_SLOT {
            continue;
        }
        let key = (i.morton, i.layer);
        run = if key == prev { run + 1 } else { 1 };
        prev = key;
        best = best.max(run);
    }
    best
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
        .filter(|l| l.layer == Layer::INSTANCES)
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
    if leaf.layer == Layer::MACROS {
        // A macro is named in every tile it touches, so a client that sees only a part of it has
        // the name. Macros are few, so the labels stay few.
        2 * tiles
    } else {
        tiles + usize::from(is_named(leaf.layer))
    }
}

/// True for the layers whose objects carry a name for a label: instances, macros and I/O cells.
fn is_named(layer: Layer) -> bool {
    layer == Layer::INSTANCES || layer == Layer::MACROS || layer == Layer::IO_CELLS
}

/// The object ids of the macros in `items`, ascending and unique.
fn macro_objects(items: &[Item], layers: &[Layer]) -> Vec<u64> {
    let Ok(slot) = layers.binary_search(&Layer::MACROS) else {
        return Vec::new();
    };
    let slot = slot as u16;
    let mut v: Vec<u64> = items
        .par_iter()
        .filter(|i| i.layer == slot)
        .map(|i| i.object)
        .collect();
    v.sort_unstable();
    v.dedup();
    v
}

/// The slot of `layer` in the sorted `layers`.
fn slot_of(layers: &[Layer], layer: Layer) -> u16 {
    layers
        .binary_search(&layer)
        .map_or(LABEL_SLOT - 1, |i| i as u16)
}

/// Writes the items of a leaf into `out`, which has exactly `expanded_len` slots.
fn expand(w: &World, leaf: &Leaf, slot: u16, out: &mut [Item]) {
    let [tx0, ty0, tx1, ty1] = span(w, leaf);
    let mut slots = out.iter_mut();
    let everywhere = leaf.layer == Layer::MACROS;
    for ty in ty0..=ty1 {
        for tx in tx0..=tx1 {
            if let Some(dst) = slots.next() {
                *dst = Item {
                    morton: morton(tx, ty),
                    layer: slot,
                    object: leaf.object,
                    rect: leaf.rect,
                    aux: u32::MAX,
                };
            }
            if everywhere && let Some(dst) = slots.next() {
                *dst = Item {
                    morton: morton(tx, ty),
                    layer: LABEL_SLOT,
                    object: leaf.object,
                    rect: leaf.rect,
                    aux: leaf.name,
                };
            }
        }
    }
    if !everywhere
        && is_named(leaf.layer)
        && let Some(dst) = slots.next()
    {
        *dst = Item {
            morton: morton(tx0, ty0),
            layer: LABEL_SLOT,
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
    size_level: Vec<u8>,
    /// `forced[z][slot]`: some tile of level `z` cannot be a vector for this layer.
    forced: Vec<Vec<AtomicBool>>,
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
fn pass1(p: &Pass1<'_>, z: u8, items: &[Item]) -> Vec<Cn> {
    let zmax = p.c.world.zmax;
    let n = p.c.layers.len();
    if items.is_empty() {
        return (0..n).map(|_| Cn::Empty).collect();
    }
    if z == zmax {
        let mut out: Vec<Cn> = (0..n).map(|_| Cn::Empty).collect();
        let mut at = 0;
        while at < items.len() {
            let tag = items[at].layer;
            let end = at + items[at..].iter().take_while(|i| i.layer == tag).count();
            let group = &items[at..end];
            at = end;
            let slot = usize::from(tag);
            if tag == LABEL_SLOT || slot >= n {
                continue;
            }
            out[slot] = if p.size_level[slot] >= zmax || group.len() > p.c.cap {
                // The parent will be a raster anyway; no list needed.
                Cn::Raster
            } else {
                Cn::Vec(
                    group
                        .iter()
                        .map(|i| Feature {
                            layer: p.c.layers[slot],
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
    let kids: [Vec<Cn>; 4] = if z < PAR_LEVELS {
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
    (0..n)
        .map(|slot| {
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
        .collect()
}

/// Decides, per layer, the first level that is a vector in every tile.
///
/// A level is a vector for a layer only if in every tile of the level all its features are at
/// least `MIN_VECTOR_PX` across and the count is at most the cap; otherwise it is a raster in
/// every tile. Both conditions only get worse towards the root, so the vector levels of a layer
/// are `vector_from..=zmax`. The finest level is always a vector.
fn decide(c: &Ctx<'_>, min_dim: &[i64]) -> Vec<u8> {
    let zmax = c.world.zmax;
    let n = c.layers.len();
    let size_level: Vec<u8> = (0..n)
        .map(|slot| {
            if min_dim[slot] == i64::MAX {
                return 0;
            }
            (0..=zmax)
                .find(|z| min_dim[slot] * TILE_PX >= MIN_VECTOR_PX * c.world.tile_side(*z))
                .unwrap_or(zmax)
        })
        .collect();
    let p = Pass1 {
        c,
        size_level,
        forced: (0..=zmax)
            .map(|_| (0..n).map(|_| AtomicBool::new(false)).collect())
            .collect(),
    };
    let _ = pass1(&p, 0, c.items);
    (0..n)
        .map(|slot| {
            (0..zmax)
                .rev()
                .find(|z| p.forced[usize::from(*z)][slot].load(Ordering::Relaxed))
                .map_or(0, |z| z + 1)
        })
        .collect()
}

/// The content id: blake3 over the header fields and every blob of the directory, in directory
/// order, with its address, group, length and hash. Two archives have the same id exactly when
/// they have the same blobs at the same addresses and the same notes about what is not in them.
fn content_id(meta: &Meta, entries: &[DirEntry]) -> [u8; 32] {
    let mut h = blake3::Hasher::new();
    h.update(b"sctiles-v1");
    for v in meta.world.origin {
        h.update(&v.to_le_bytes());
    }
    h.update(&[meta.world.log2_side, meta.world.zmax]);
    h.update(&meta.dbu_per_micron.to_le_bytes());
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
    h.update(&(meta.layers.len() as u32).to_le_bytes());
    for (l, s) in meta.layers.iter().zip(&meta.layer_sizes) {
        h.update(&[l.kind as u8]);
        h.update(&l.tech.to_le_bytes());
        h.update(&s[0].to_le_bytes());
        h.update(&s[1].to_le_bytes());
    }
    h.update(&(meta.tech.len() as u32).to_le_bytes());
    for t in &meta.tech {
        h.update(&(t.name.len() as u32).to_le_bytes());
        h.update(t.name.as_bytes());
        h.update(&[t.kind as u8, t.direction as u8]);
    }
    h.update(&(meta.notes.len() as u32).to_le_bytes());
    for n in &meta.notes {
        h.update(n.code.as_bytes());
        h.update(&(n.text.len() as u32).to_le_bytes());
        h.update(n.text.as_bytes());
    }
    h.update(&(entries.len() as u64).to_le_bytes());
    for e in entries {
        h.update(&[e.id.z]);
        h.update(&e.group.to_le_bytes());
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
    // The layers of the archive: the distinct layers of the rectangles, in order.
    let merge_layers = |mut a: Vec<Layer>, b: Vec<Layer>| {
        a.extend(b);
        a.sort_unstable();
        a.dedup();
        a
    };
    let mut layers: Vec<Layer> = sc_kernel::reduce::tree_reduce(
        &leaves,
        sc_kernel::reduce::GRAIN,
        |chunk| merge_layers(Vec::new(), chunk.iter().map(|l| l.layer).collect()),
        merge_layers,
    )
    .unwrap_or_default();
    layers.retain(|l| *l != Layer::LABELS);
    let slots = layers.len();
    let counts: [u64; 32] = sc_kernel::reduce::tree_reduce(
        &leaves,
        sc_kernel::reduce::GRAIN,
        |chunk| {
            let mut n = [0u64; 32];
            for l in chunk {
                n[usize::from(l.layer.kind as u8)] += 1;
            }
            n
        },
        |mut a, b| {
            for (x, y) in a.iter_mut().zip(b) {
                *x += y;
            }
            a
        },
    )
    .unwrap_or([0; 32]);
    let rects: Vec<(Kind, u64)> = Kind::ALL
        .iter()
        .filter(|k| counts[usize::from(**k as u8)] > 0)
        .map(|k| (*k, counts[usize::from(*k as u8)]))
        .collect();
    let max_tech = layers
        .iter()
        .filter(|l| l.kind.has_tech() && l.tech != Layer::NONE)
        .map(|l| usize::from(l.tech) + 1)
        .max()
        .unwrap_or(0);
    let tech = tech_table(design, max_tech);
    let (mut world, median_h) = world_of(design, &leaves);
    let merge_dims = |mut a: Vec<i64>, b: Vec<i64>| {
        for (x, y) in a.iter_mut().zip(b) {
            *x = (*x).min(y);
        }
        a
    };
    let min_dim: Vec<i64> = sc_kernel::reduce::tree_reduce(
        &leaves,
        sc_kernel::reduce::GRAIN,
        |chunk| {
            let mut a = vec![i64::MAX; slots];
            for l in chunk {
                if let Ok(s) = layers.binary_search(&l.layer) {
                    a[s] = a[s].min(i64::from(
                        (l.rect[2] - l.rect[0]).min(l.rect[3] - l.rect[1]),
                    ));
                }
            }
            a
        },
        merge_dims,
    )
    .unwrap_or_else(|| vec![i64::MAX; slots]);
    let (layer_sizes, layer_counts) = typical_sizes(&leaves, &layers);
    // The finest level starts where the instances are legible. When a tile of it holds more
    // rectangles of a layer than the cap (a dense routed design), it grows to the level that the
    // ratio of the largest tile to the cap asks for, as far as the entry budget allows, and on
    // while each level lowers the largest tile, up to the hard limit: nothing is cut and no
    // layer is a raster at the finest level.
    let zmax_start = world.zmax;
    let limit = MAX_ZMAX.min(world.log2_side);
    let budget = (ENTRIES_PER_LEAF * leaves.len() as u64).max(opts.min_entry_budget);
    let mut deepen_steps = 0u32;
    let mut budget_stop = 0u64;
    let mut items = make_items(&world, &leaves, &layers);
    let mut most = most_in_a_tile(&items);
    while most > opts.feature_cap && world.zmax < limit {
        let target = target_level(&world, &leaves, most, opts.feature_cap, limit, budget);
        if target.level == world.zmax {
            budget_stop = target.next_entries;
            break;
        }
        let deeper = World {
            zmax: target.level,
            ..world
        };
        // One array at a time: the old one goes before the new one is built.
        drop(std::mem::take(&mut items));
        deepen_steps += 1;
        let next = make_items(&deeper, &leaves, &layers);
        let next_most = most_in_a_tile(&next);
        // Shapes stacked on one another stay together at any depth: stop when a level does not
        // lower the largest tile (the tiles over the cap are reported).
        if next_most >= most {
            drop(next);
            items = make_items(&world, &leaves, &layers);
            break;
        }
        (world, items, most) = (deeper, next, next_most);
    }
    let n_leaves = leaves.len() as u64;
    drop(leaves);
    let bucket = t.elapsed();

    let t = Clock::start();
    let mut ctx = Ctx {
        world,
        cap: opts.feature_cap,
        design,
        items: &items,
        layers: &layers,
        vector_from: vec![world.zmax; slots],
        macro_h: 4 * median_h,
        macros: macro_objects(&items, &layers),
    };
    ctx.vector_from = decide(&ctx, &min_dim);
    let mut sink = Sink::new(world.zmax, slots);
    let root = walk(&ctx, TileId { z: 0, x: 0, y: 0 }, ctx.items, &mut sink);
    drop(root);
    let tiles_wall = t.elapsed();

    let t = Clock::start();
    let mut blobs = std::mem::take(&mut sink.blobs);
    sc_kernel::sort::sort_by_key(&mut blobs, |b| (b.0, b.1));
    let hashes: Vec<[u8; 16]> = blobs
        .par_iter()
        .map(|(_, _, b)| {
            let h = blake3::hash(b);
            let mut o = [0u8; 16];
            o.copy_from_slice(&h.as_bytes()[..16]);
            o
        })
        .collect();
    let mut sizes: Vec<u64> = blobs.iter().map(|b| b.2.len() as u64).collect();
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
        .map(|((id, group, b), h)| DirEntry {
            id: *id,
            group: *group,
            len: u32::try_from(b.len()).unwrap_or(u32::MAX),
            hash: *h,
        })
        .collect();
    let mut counts = notes.list();
    if world.zmax > zmax_start {
        counts.push(("zmax_deepened_by", u64::from(world.zmax - zmax_start)));
    }
    if budget_stop > 0 && sink.over_tiles > 0 {
        counts.push(("zmax_budget_stop", budget_stop));
    }
    if sink.over_tiles > 0 {
        counts.push(("zmax_tiles_over_feature_cap", sink.over_tiles));
        counts.push(("zmax_max_features_in_a_tile", sink.over_max));
    }
    let mut meta = Meta {
        content_id: [0; 32],
        world,
        die: design.die.map(|d| [d.lo.x, d.lo.y, d.hi.x, d.hi.y]),
        dbu_per_micron: design
            .libs
            .as_deref()
            .map_or(0, sc_db::LibSet::dbu_per_micron),
        groups: {
            let mut g: Vec<u16> = entries.iter().map(|e| e.group).collect();
            g.sort_unstable();
            g.dedup();
            g
        },
        layers: layers.clone(),
        layer_sizes,
        layer_counts,
        group_bytes: {
            let mut by: std::collections::BTreeMap<u16, u64> = std::collections::BTreeMap::new();
            for e in &entries {
                *by.entry(e.group).or_insert(0) += u64::from(e.len);
            }
            by.into_values().collect()
        },
        tech: tech.clone(),
        tile_count: entries.len() as u64,
        notes: diagnostics(&counts, opts.feature_cap)
            .iter()
            .map(|d| Note {
                code: d.code().as_str().to_owned(),
                text: d.message.clone(),
            })
            .collect(),
    };
    meta.content_id = content_id(&meta, &entries);
    let total_bytes: u64 = sizes.iter().sum::<u64>()
        + (entries.len() * crate::container::ENTRY + crate::container::HEADER) as u64;
    let payload: Vec<Vec<u8>> = blobs.into_iter().map(|b| b.2).collect();
    write(out, &meta, &entries, &payload)?;
    let write_time = t.elapsed();

    Ok(BuildReport {
        world,
        levels: sink.levels.clone(),
        leaves: n_leaves,
        entries: items.len() as u64,
        tiles: entries.len() as u64,
        raster_blocks: layers
            .iter()
            .zip(&sink.raster_blocks)
            .map(|(l, n)| (*l, *n))
            .collect(),
        layers: layers.clone(),
        tech,
        rects,
        zmax_start,
        deepen_steps,
        total_bytes,
        max_tile_bytes,
        p99_tile_bytes,
        notes: counts,
        feature_cap: opts.feature_cap,
        vector_from: layers
            .iter()
            .zip(&ctx.vector_from)
            .map(|(l, z)| (*l, *z))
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

/// Steps of the size histogram per octave.
const SIZE_STEPS: usize = 8;
/// Buckets of the size histogram: 32 octaves of 32-bit sizes.
const SIZE_BUCKETS: usize = 32 * SIZE_STEPS;

/// The histogram bucket of a size (at least 1).
fn size_bucket(v: i64) -> usize {
    let v = v.clamp(1, i64::from(i32::MAX)) as u64;
    let octave = 63 - v.leading_zeros() as usize;
    let into = ((v - (1 << octave)) * SIZE_STEPS as u64) >> octave;
    octave * SIZE_STEPS + into as usize
}

/// The middle of a bucket, in the size unit.
fn size_of_bucket(b: usize) -> u32 {
    let (octave, into) = (b / SIZE_STEPS, (b % SIZE_STEPS) as u64);
    let base = 1u64 << octave;
    let step = (base / SIZE_STEPS as u64).max(1);
    u32::try_from((base + into * base / SIZE_STEPS as u64 + step / 2).min(u64::from(u32::MAX)))
        .unwrap_or(u32::MAX)
}

/// The typical width and height of the rectangles of each layer and the number of rectangles of
/// each layer (the median, from a histogram
/// with eight steps per octave, so within about 6 percent; width and height are taken apart, so
/// the pair of a layer with mixed shapes is not the size of one rectangle). The histograms are
/// integer counts that add, so the result does not depend on the thread count.
///
/// Memory: the leaves are cut into at most one slice per worker thread, and each slice builds its
/// own histograms, one of 4 KiB (two axes of 256 buckets of 8 bytes) for each layer it meets and
/// none for the others. The peak is at most threads times (layers touched times 4 KiB), plus a
/// pointer per layer and slice; it does not grow with the number of rectangles.
fn typical_sizes(leaves: &[crate::geometry::Leaf], layers: &[Layer]) -> (Vec<[u32; 2]>, Vec<u64>) {
    type Hist = Box<[[u64; SIZE_BUCKETS]; 2]>;
    type Slice = Vec<Option<Hist>>;
    let workers = sc_kernel::pool::threads().max(1);
    let per = leaves.len().div_ceil(workers).max(1);
    let merged: Slice = sc_kernel::reduce::tree_reduce(
        leaves,
        per,
        |chunk| {
            let mut h: Slice = vec![None; layers.len()];
            for l in chunk {
                if let Ok(s) = layers.binary_search(&l.layer) {
                    let hist = h[s].get_or_insert_with(|| Box::new([[0; SIZE_BUCKETS]; 2]));
                    hist[0][size_bucket(i64::from(l.rect[2]) - i64::from(l.rect[0]))] += 1;
                    hist[1][size_bucket(i64::from(l.rect[3]) - i64::from(l.rect[1]))] += 1;
                }
            }
            h
        },
        |mut a: Slice, b: Slice| {
            for (x, y) in a.iter_mut().zip(b) {
                match (x.as_mut(), y) {
                    (Some(x), Some(y)) => {
                        for axis in 0..2 {
                            for (p, q) in x[axis].iter_mut().zip(&y[axis]) {
                                *p += q;
                            }
                        }
                    }
                    (None, y) => *x = y,
                    (Some(_), None) => {}
                }
            }
            a
        },
    )
    .unwrap_or_else(|| vec![None; layers.len()]);
    let empty: Hist = Box::new([[0; SIZE_BUCKETS]; 2]);
    let hist: Vec<&Hist> = merged
        .iter()
        .map(|h| h.as_ref().unwrap_or(&empty))
        .collect();
    let counts: Vec<u64> = hist.iter().map(|h| h[0].iter().sum()).collect();
    let sizes = hist
        .iter()
        .map(|h| {
            let median = |axis: &[u64; SIZE_BUCKETS]| {
                let total: u64 = axis.iter().sum();
                let mut seen = 0u64;
                for (b, n) in axis.iter().enumerate() {
                    seen += n;
                    if total > 0 && seen * 2 >= total {
                        return size_of_bucket(b);
                    }
                }
                0
            };
            [median(&h[0]), median(&h[1])]
        })
        .collect();
    (sizes, counts)
}

#[cfg(test)]
mod size_tests {
    use super::*;

    #[test]
    fn size_buckets_round_trip_within_a_step() {
        for v in [
            1i64,
            2,
            3,
            7,
            8,
            9,
            100,
            460,
            2720,
            65_536,
            1_000_003,
            i64::from(i32::MAX),
        ] {
            let m = i64::from(size_of_bucket(size_bucket(v)));
            // Within one step of the octave (an eighth) of the value.
            assert!((m - v).abs() <= (v / 8).max(1), "{v} -> {m}");
        }
        // Buckets are ordered like the sizes.
        assert!(size_bucket(100) < size_bucket(101 + 100 / 8));
        assert_eq!(size_bucket(0), size_bucket(1));
    }
}
