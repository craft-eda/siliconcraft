//! The tile pyramid viewer: camera, cover, cache, fetch policy, picking and the wgpu drawing.
//!
//! `mod.rs` holds everything that needs no GPU so it can be tested. `gpu.rs` draws with
//! egui-wgpu callbacks.
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    clippy::cast_lossless,
    clippy::too_many_lines,
    clippy::many_single_char_names,
    reason = "pixel, tile and DBU arithmetic between bounded integers and f32 or f64"
)]

mod cache;
mod fetch;
pub mod gpu;
mod residency;
pub mod source;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

pub use cache::ByteLru;
#[cfg(test)]
use fetch::FetchQueue;
pub use fetch::{Fetched, Fetcher, Key, Loaded};
pub use residency::{GpuOp, GpuWork, Residency, Upload};
pub use sc_tiles::route::ClientMeta;
use sc_tiles::{Feature, Kind, Tile, TileId, World, cover};
pub use source::{CachedSource, DiskCache, HttpSource, TileSource, WebSource, valid_cid};

/// The least byte cap of the tile cache of a pyramid.
pub const CACHE_FLOOR: usize = 256 << 20;
/// The largest byte cap of the tile cache of a pyramid.
pub const CACHE_CEILING: usize = 4 << 30;

/// The byte cap of the tile cache of a pyramid on a machine with `installed` bytes of memory:
/// a sixteenth of it, at least [`CACHE_FLOOR`] and at most [`CACHE_CEILING`]. A machine whose
/// memory cannot be read (`None`) gets the floor.
///
/// Memory bound of one pyramid. The cache holds the compressed bytes of each blob as it arrived.
/// The blobs of the last plan (its tiles in every shown group, the stand-ins drawn for them, the
/// ancestors of its tiles up to the root of every group) are kept: they also hold what the window
/// reads of them, the vectors and labels of one decode (the pick data, never a raster sample),
/// and their GPU copy; the cache counts the bytes and the pick data. A kept blob is never
/// evicted; every other blob is, least recently used first, so the cache holds
/// `max(cap, kept bytes)`. A plan is cut to a coarser level until its estimate (its tiles and
/// their ancestors, per group and level: the mean of the blobs seen, else the mean of the same
/// kind of blob, raster or vector, else a prior) is at most `cap / 2` in the cache and at most
/// `cap / 2` on the GPU, and every plan after a settled one checks the real bytes of that plan's
/// kept blobs, in the cache and on the GPU, and cuts one more level when either exceeds
/// `cap / 2`. So, once a plan has been checked, its kept blobs take at most `cap / 2` in the
/// cache and `cap / 2` on the GPU. While a plan is not settled the blobs of the last settled plan
/// stay kept too: two kept sets, at most `cap` in the cache and `cap` on the GPU. The children
/// drawn for a tile on a zoom out are kept by the plan that draws them and counted with it, so a
/// plan's set is not bounded by a count of tiles but by these bytes. Between two plans only the
/// blobs that arrived since the last one are added, and each blob of a plan is asked for once,
/// so the transient excess is the blobs of one plan. The one exception is level 0, the floor of
/// the cut: a tile and its root are the same blob, so the kept set there is one blob per shown
/// group, whatever its size.
///
/// A decoded blob goes to the GPU with its rasters in one upload, which the core drops once the
/// GPU has acknowledged it: the rasters are on the CPU only between the decode and that
/// acknowledgement. The GPU holds the decoded blobs of the kept sets and nothing else (a blob
/// that leaves them is freed in the same list of work); each is its instances (16 bytes a
/// rectangle) and one texture of [`sc_tiles::RASTER_BYTES`] per kind that is a raster.
#[must_use]
pub fn cache_budget(installed: Option<u64>) -> usize {
    installed.map_or(CACHE_FLOOR, |b| {
        usize::try_from(b / 16)
            .unwrap_or(usize::MAX)
            .clamp(CACHE_FLOOR, CACHE_CEILING)
    })
}

/// The memory installed in this machine in bytes, `None` when it cannot be read: the physical
/// memory of the process information on macOS, `MemTotal` of `/proc/meminfo` on Linux.
#[must_use]
pub fn installed_memory() -> Option<u64> {
    #[cfg(target_os = "macos")]
    {
        Some(objc2_foundation::NSProcessInfo::processInfo().physicalMemory()).filter(|b| *b > 0)
    }
    #[cfg(target_os = "linux")]
    {
        meminfo_total(&std::fs::read_to_string("/proc/meminfo").ok()?)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        None
    }
}

/// `MemTotal` of the text of `/proc/meminfo` in bytes (the kernel writes it in kB, 1024 bytes);
/// `None` without that line, with another unit or with a number that does not read.
#[cfg(any(target_os = "linux", test))]
fn meminfo_total(text: &str) -> Option<u64> {
    let line = text.lines().find_map(|l| l.strip_prefix("MemTotal:"))?;
    let mut parts = line.split_whitespace();
    let n: u64 = parts.next()?.parse().ok()?;
    (parts.next() == Some("kB") && parts.next().is_none())
        .then(|| n.checked_mul(1024))
        .flatten()
        .filter(|b| *b > 0)
}

/// The size of a blob that has a raster, before one of its group has been seen: two rasters
/// with not a byte saved by the compression, and their two textures.
const RASTER_PRIOR: Size = Size {
    bytes: 2 * sc_tiles::RASTER_BYTES,
    gpu: 2 * sc_tiles::RASTER_BYTES,
};

/// The size of a blob without a raster, before one of its group has been seen.
const VECTOR_PRIOR: Size = Size {
    bytes: 32 << 10,
    gpu: 32 << 10,
};

/// What the cache counts for an entry besides its bytes: the key, the map and the age queue.
const ENTRY_BYTES: usize = 64;

/// The blobs that arrived of a group (and level or kind): their number, the bytes they take in
/// the cache once kept and the bytes of their GPU copy.
#[derive(Clone, Copy, Default)]
struct Seen {
    n: usize,
    bytes: usize,
    gpu: usize,
}

/// The size of one blob: in the cache once kept and on the GPU.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Size {
    bytes: usize,
    gpu: usize,
}

/// The mean blob of what was seen; `None` for no blob.
fn mean(s: Option<&Seen>) -> Option<Size> {
    s.filter(|s| s.n > 0).map(|s| Size {
        bytes: s.bytes / s.n,
        gpu: s.gpu / s.n,
    })
}

/// What the cache knows about a tile.
#[derive(Clone)]
pub enum Entry {
    /// The server has no tile here: everything below is empty too.
    Empty,
    /// The compressed bytes of a blob as they arrived, and its pick data while the blob is
    /// kept and decoded (on the GPU then too).
    Blob {
        /// The compressed bytes.
        bytes: Arc<[u8]>,
        /// What the window reads of the decoded blob; `None` while it is not decoded.
        pick: Option<Arc<Loaded>>,
    },
}

impl Entry {
    /// The bytes the cache counts for it.
    fn size(&self) -> usize {
        match self {
            Entry::Empty => ENTRY_BYTES,
            Entry::Blob { bytes, pick } => {
                ENTRY_BYTES + bytes.len() + pick.as_deref().map_or(0, pick_bytes)
            }
        }
    }
}

/// The state of a tile for the fallback walk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    /// Not fetched.
    Missing,
    /// Known empty.
    Empty,
    /// Its compressed bytes are cached; it is not decoded (not drawable).
    Cached,
    /// Decoded and uploaded.
    Loaded,
}

/// What to draw for a needed tile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fallback {
    /// The tile itself.
    Own,
    /// The nearest decoded ancestor, clipped to the tile's area.
    Ancestor(TileId),
    /// The tile or an ancestor is known empty.
    Nothing,
    /// No tile at any level: a hole.
    Hole,
}

/// The ancestors of `tiles` up to the root, each once, in the order of the tiles and finer first
/// within the chain of a tile.
fn ancestors_of(tiles: &[TileId]) -> Vec<TileId> {
    let mut seen: HashSet<TileId> = HashSet::new();
    let mut out = Vec::new();
    for t in tiles {
        let mut c = *t;
        while c.z > 0 {
            c = TileId {
                z: c.z - 1,
                x: c.x / 2,
                y: c.y / 2,
            };
            if !seen.insert(c) {
                break;
            }
            out.push(c);
        }
    }
    out
}

/// The four children of `t`.
fn children(t: TileId) -> [TileId; 4] {
    let (z, x, y) = (t.z + 1, t.x * 2, t.y * 2);
    [
        TileId { z, x, y },
        TileId { z, x: x + 1, y },
        TileId { z, x, y: y + 1 },
        TileId {
            z,
            x: x + 1,
            y: y + 1,
        },
    ]
}

/// Picks what to draw for `id`: itself, else the nearest loaded ancestor (one whose bytes are
/// cached but not decoded is not drawable).
pub fn fallback(id: TileId, state: &impl Fn(TileId) -> Slot) -> Fallback {
    let mut cur = id;
    loop {
        match state(cur) {
            Slot::Loaded => {
                return if cur == id {
                    Fallback::Own
                } else {
                    Fallback::Ancestor(cur)
                };
            }
            Slot::Empty => return Fallback::Nothing,
            Slot::Missing | Slot::Cached => {}
        }
        if cur.z == 0 {
            return Fallback::Hole;
        }
        cur = TileId {
            z: cur.z - 1,
            x: cur.x / 2,
            y: cur.y / 2,
        };
    }
}

/// The camera: centre in DBU and points per DBU.
#[derive(Clone, Copy, Debug)]
pub struct Camera {
    /// Centre.
    pub center: [f64; 2],
    /// Points per DBU.
    pub scale: f64,
}

/// The first pixel whose centre is at or past the edge `e`. A quad covers a pixel when its centre
/// is inside it, left edge included, so a scissor edge cut here holds exactly the pixels the quad
/// covers, also when the edge lies on a centre.
fn first_pixel(e: f64) -> f64 {
    (e - 0.5).ceil()
}

/// The scissor of the tile area `ab` (DBU) in canvas pixels: the area edges rounded to whole
/// pixels. `view_px` must be the viewport size the shader gets (`canvas::viewport_px`): the quads
/// and the scissors of neighbouring tiles then meet at the same pixel edge.
#[must_use]
pub(crate) fn clip_px(ab: [i64; 4], center: [f64; 2], pxd: f64, view_px: [f64; 2]) -> [i32; 4] {
    let sx = |wx: i64| view_px[0] / 2.0 + (wx as f64 - center[0]) * pxd;
    let sy = |wy: i64| view_px[1] / 2.0 - (wy as f64 - center[1]) * pxd;
    [
        first_pixel(sx(ab[0])).clamp(0.0, view_px[0]) as i32,
        first_pixel(sy(ab[3])).clamp(0.0, view_px[1]) as i32,
        first_pixel(sx(ab[2])).clamp(0.0, view_px[0]) as i32,
        first_pixel(sy(ab[1])).clamp(0.0, view_px[1]) as i32,
    ]
}

/// The tile origin minus the camera centre in DBU as two f32: the rounded difference and the
/// rounding error. Both come from the f64 difference.
#[must_use]
pub(crate) fn split_offset(sb: [i64; 4], center: [f64; 2]) -> ([f32; 2], [f32; 2]) {
    let d = [sb[0] as f64 - center[0], sb[1] as f64 - center[1]];
    let hi = [d[0] as f32, d[1] as f32];
    let lo = [
        (d[0] - f64::from(hi[0])) as f32,
        (d[1] - f64::from(hi[1])) as f32,
    ];
    (hi, lo)
}

/// One tile draw: the decoded blob `source` of `group`, clipped to the screen area of `area`.
#[derive(Clone, Copy, Debug)]
pub struct Draw {
    /// The group of the blob: `sc_tiles::PLACEMENT` or a technology layer.
    pub group: u16,
    /// The tile whose data is drawn.
    pub source: TileId,
    /// The needed tile whose screen area clips the draw.
    pub area: TileId,
    /// Clip box `[x0, y0, x1, y1]` in physical pixels from the canvas top left.
    pub clip: [i32; 4],
    /// Tile origin minus camera centre in DBU, rounded to f32 after the f64 subtraction.
    pub offset: [f32; 2],
    /// What the f32 rounding of `offset` left out (the rest of the f64 difference, as f32). The
    /// shader adds it after the rectangle, so far from the origin a DBU stays a DBU.
    pub offset_lo: [f32; 2],
    /// Edge of the source tile in DBU.
    pub tile_size: f32,
}

/// The result of planning a frame.
pub struct Plan {
    /// Level of the needed tiles.
    pub z: u8,
    /// Needed tiles, nearest to the centre first.
    #[allow(dead_code, reason = "read by the tests")]
    pub needed: Vec<TileId>,
    /// What to draw, coarse sources first.
    pub draws: Vec<Draw>,
    /// Every needed tile or an ancestor is known.
    pub no_hole: bool,
    /// Every needed tile is known (decoded or empty).
    pub sharp: bool,
    /// How many levels coarser than the screen asks the tiles are, so that the plan fits the
    /// memory budget; 0 when the view is at its natural level and while no blob has been seen
    /// (the cut then rests on priors only).
    pub reduced: u8,
    /// Physical pixels per DBU.
    #[allow(dead_code, reason = "read by the tests")]
    pub px_per_dbu: f64,
}

/// What the canvas says while the plan is cut to a coarser level than the scale asks for.
#[must_use]
pub fn reduced_note(plan: &Plan) -> Option<String> {
    (plan.reduced > 0).then(|| {
        format!(
            "Reduced detail: tiles {} level{} coarser, the tile cache is too small for the layers shown.",
            plan.reduced,
            if plan.reduced == 1 { "" } else { "s" }
        )
    })
}

/// The group of the clock tree layer. It is not a group of the archive: the tile route builds it
/// on request under the name `ctree-<build>`, and the core fetches, caches and draws it with the
/// groups of the layout. No archive has a layer with this index (`Layer::NONE` is one more).
pub const CTREE_GROUP: u16 = u16::MAX - 1;
/// The group of the markers of the rule check layer, `drc-<scope>-<build>` on the tile route.
pub const DRC_GROUP: u16 = u16::MAX - 2;
/// The group of the bins of the rule check layer, `drcbin-<scope>-<build>`.
pub const DRC_BIN_GROUP: u16 = u16::MAX - 3;
/// The group of the hierarchy colour layer, `hier-<digest>` on the tile route.
pub const HIER_GROUP: u16 = u16::MAX - 4;
/// The group of the route map layer, `route-<source>-<build>` on the tile route.
pub const ROUTE_GROUP: u16 = u16::MAX - 5;

/// Whether `group` is built on request by the server (a name on the tile route), not a group of
/// the archive.
#[must_use]
pub fn is_lazy(group: u16) -> bool {
    matches!(
        group,
        CTREE_GROUP | DRC_GROUP | DRC_BIN_GROUP | HIER_GROUP | ROUTE_GROUP
    )
}

/// The paint order of a group: the placement layers first, then the technology layers from the
/// bottom.
#[must_use]
pub fn group_rank(group: u16) -> u32 {
    if group == sc_tiles::PLACEMENT {
        0
    } else if group == DRC_GROUP || group == DRC_BIN_GROUP {
        // The markers lie over every other layer, the clock tree included.
        u32::from(u16::MAX) + 1
    } else if group == HIER_GROUP {
        // The colours of the hierarchy lie over the layout and its technology layers.
        u32::from(u16::MAX)
    } else if group == ROUTE_GROUP {
        // The route map lies over the layout and below the colours of the hierarchy.
        u32::from(u16::MAX) - 1
    } else {
        1 + u32::from(group)
    }
}

/// The bytes of the pick data of a blob: the vectors and labels of a layout tile, or the content
/// of a clock tree, rule check or hierarchy tile.
#[must_use]
pub fn pick_bytes(l: &Loaded) -> usize {
    let ct = l
        .ctree
        .as_ref()
        .map_or(0, |c| c.segments.len() * 80 + c.points.len() * 40);
    let drc = l.drc.as_ref().map_or(0, |d| {
        (d.markers.len() + d.bins.len()) * 24
            + d.bins.iter().map(|b| b.counts.len() * 8).sum::<usize>()
    });
    let hier = l
        .hier
        .as_ref()
        .map_or(0, |h| (h.cells.len() + h.bins.len()) * 24);
    let route = l.route.as_ref().map_or(0, |r| {
        r.cells.len() * 8 + (r.demand.len() + r.cap.len()) * 8
    });
    tile_pick_bytes(&l.tile) + l.raster_layers.len() * 8 + ct + drc + hier + route
}

/// The bytes the GPU holds for a decoded blob: 16 bytes a rectangle and a texture of
/// [`sc_tiles::RASTER_BYTES`] per kind that is a raster (the layers of a kind share one), or the
/// instances of a clock tree, rule check or hierarchy tile. Known exactly once it is decoded.
#[must_use]
pub fn gpu_bytes(l: &Loaded) -> usize {
    let rects: usize = l.tile.vectors.iter().map(|v| v.1.len()).sum();
    let mut kinds: Vec<sc_tiles::Kind> = l.raster_layers.iter().map(|r| r.kind).collect();
    kinds.sort_unstable_by_key(|k| *k as u8);
    kinds.dedup();
    let ct = l
        .ctree
        .as_ref()
        .map_or(0, |c| c.segments.len() * 80 + c.points.len() * 40);
    let drc = l
        .drc
        .as_ref()
        .map_or(0, |d| (d.markers.len() + d.bins.len()) * 24);
    let hier = l
        .hier
        .as_ref()
        .map_or(0, |h| (h.cells.len() + h.bins.len()) * 24);
    let route = l.route.as_ref().map_or(0, |r| r.cells.len() * 24);
    rects * 16 + kinds.len() * sc_tiles::RASTER_BYTES + ct + drc + hier + route
}

/// The bytes of the vectors and labels of a tile.
#[must_use]
pub fn tile_pick_bytes(t: &Tile) -> usize {
    let vectors: usize = t
        .vectors
        .iter()
        .map(|v| v.1.len() * std::mem::size_of::<Feature>())
        .sum();
    let labels: usize = t.labels.iter().map(|l| l.1.len() + 32).sum();
    vectors + labels + 256
}

/// The instance data of a rectangle: `[x, y, w, h]` relative to the tile origin as f32.
///
/// Exact while the distance to the origin is below 2^24 DBU.
#[must_use]
pub fn instance_rect(rect: [i32; 4], origin: [i64; 2]) -> [f32; 4] {
    let x = i64::from(rect[0]) - origin[0];
    let y = i64::from(rect[1]) - origin[1];
    [
        x as f32,
        y as f32,
        (i64::from(rect[2]) - i64::from(rect[0])) as f32,
        (i64::from(rect[3]) - i64::from(rect[1])) as f32,
    ]
}

/// How long a tile that failed to load waits before it is asked for again, in seconds.
pub(crate) const RETRY_AFTER: f64 = 2.0;

/// Operations kept for a GPU that does not acknowledge before the core sends a full state.
const OUTBOX_MAX: usize = 4096;

/// The level a pyramid is planned at, held from frame to frame.
///
/// The level depends on the zoom (the natural level), the size of the canvas and the sizes of the
/// blobs seen, never on where the camera is: the tile count it is judged by is the most a view
/// of that size can need at the level. A cut relaxes only when the finer level is under 3/8 of
/// the cap while it tightens above 1/2, so a camera that stands still or pans stays at its
/// level. What remains timing dependent is the sizes seen (which blobs arrived first).
#[derive(Clone, Copy)]
struct Cut {
    /// The level the scale asks for.
    natural: u8,
    /// The level used.
    level: u8,
    /// The finest level allowed, lowered when the real bytes of a plan came out over half of
    /// the cap; it holds until the natural level changes.
    max: u8,
}

/// One pyramid, one content id: its cache, its fetchers and what the GPU has still to do.
pub struct Pyramid {
    /// The pyramid.
    pub meta: ClientMeta,
    cache: ByteLru<Key, Entry>,
    /// The blobs the cache never evicts and keeps decoded: those of the last plan and, while it
    /// is not sharp, those of the last sharp plan (see [`Pyramid::plan`]).
    keep: HashSet<Key>,
    /// The blobs of the last settled plan (sharp, or with no hole and only tiles that wait
    /// after a failure).
    sharp_keep: HashSet<Key>,
    /// The last plan was settled.
    settled: bool,
    /// The blobs of the last plan's own view: its tiles, their ancestors and the roots, without
    /// the children it drew for a zoom out. The cut checks their real bytes.
    view_keep: HashSet<Key>,
    /// The blobs that are decoded: they hold pick data and are on the GPU (or on their way to
    /// it). Always part of `keep`, as of the last plan.
    decoded: HashSet<Key>,
    /// Decoded blobs whose GPU copy was cleared: their next decode is uploaded again.
    reupload: HashSet<Key>,
    /// The largest bin total seen per rule check bin group and level, from every bin tile that
    /// arrived (kept or not), so the legend holds while the view pans.
    bin_max: HashMap<(u16, u8), u64>,
    /// The largest value of the decoded route map tiles in the view `heat`, per level, for the
    /// same legend.
    heat_max: HashMap<u8, u64>,
    /// What the route map tiles are uploaded as: a mode and a layer.
    heat: crate::kit::overlay::heat::HeatView,
    /// The tiles the last plan needed (nearest to the centre first).
    last_needed: Vec<TileId>,
    /// Bytes and number of the blobs that arrived (decoded or empty), per group and level.
    seen_level: HashMap<(u16, u8), Seen>,
    /// The same per group and kind of blob: has a raster or not (an empty tile counts as none).
    seen_kind: HashMap<(u16, bool), Seen>,
    /// The same per group.
    seen_group: HashMap<u16, Seen>,
    /// The level the plan was cut to, see [`Cut`].
    cut: Option<Cut>,
    /// The fetch pool.
    pub fetcher: Fetcher,
    failed: HashMap<Key, f64>,
    /// What the GPU still has to be told, in order: uploads of decoded tiles and the frees of
    /// tiles that left the kept set or the cache.
    pending: Vec<GpuOp>,
    /// Requests issued.
    pub requested: u64,
    /// Failed requests.
    pub errors: u64,
    /// Last error text.
    pub last_error: Option<String>,
}

impl Pyramid {
    fn new(meta: ClientMeta, fetcher: Fetcher, cap: usize) -> Pyramid {
        Pyramid {
            meta,
            cache: ByteLru::with_class(cap, |k: &Key| u64::from(k.0)),
            keep: HashSet::new(),
            sharp_keep: HashSet::new(),
            settled: false,
            view_keep: HashSet::new(),
            decoded: HashSet::new(),
            reupload: HashSet::new(),
            bin_max: HashMap::new(),
            heat_max: HashMap::new(),
            heat: crate::kit::overlay::heat::HeatView::default(),
            last_needed: Vec::new(),
            seen_level: HashMap::new(),
            seen_kind: HashMap::new(),
            seen_group: HashMap::new(),
            cut: None,
            fetcher,
            failed: HashMap::new(),
            pending: Vec::new(),
            requested: 0,
            errors: 0,
            last_error: None,
        }
    }

    /// Drops the blobs of `group` and tells the GPU to free them.
    fn drop_group(&mut self, group: u16) {
        let keys: Vec<Key> = self
            .cache
            .keys()
            .filter(|k| k.0 == group)
            .copied()
            .collect();
        for k in keys {
            self.cache.remove(&k);
            self.gpu_evict(k);
        }
        self.failed.retain(|k, _| k.0 != group);
        self.bin_max.retain(|k, _| k.0 != group);
        if group == ROUTE_GROUP {
            self.heat_max.clear();
        }
        // A queued decode of the group's bytes is of the old name: it goes too.
        self.fetcher.forget_group(group);
    }

    /// Tells the GPU to free `k`. An upload of it that has not been handed out yet is dropped,
    /// so the pending list of a pyramid that is not drawn stays within its kept set.
    fn gpu_evict(&mut self, k: Key) {
        self.decoded.remove(&k);
        self.reupload.remove(&k);
        self.pending
            .retain(|op| !matches!(op, GpuOp::Upload(u) if u.key() == k));
        self.pending.push(GpuOp::Evict(k));
    }

    /// Puts an entry with no pick data (an empty tile, or compressed bytes taken over from
    /// another pyramid).
    fn put(&mut self, id: Key, entry: Entry) {
        let size = entry.size();
        let ev = self.cache.insert(id, entry, size, &self.keep);
        for k in ev {
            self.gpu_evict(k);
        }
    }

    /// Takes a finished fetch or decode of `id` into the cache: an empty tile, or the compressed
    /// bytes of a blob and what their decode gave. A blob of the kept set is attached (its pick
    /// data kept, its rasters sent to the GPU); any other blob keeps only its bytes, the decode
    /// is dropped here.
    fn arrive(&mut self, id: Key, fetched: Option<Fetched>) {
        let attach = self.keep.contains(&id);
        self.take(id, fetched, attach);
    }

    /// [`Pyramid::arrive`], attaching the decode when `attach` holds.
    fn take(&mut self, id: Key, fetched: Option<Fetched>, attach: bool) {
        let first = self.cache.peek(&id).is_none();
        let Some(f) = fetched else {
            if first {
                let size = Size {
                    bytes: ENTRY_BYTES,
                    gpu: 0,
                };
                self.seen(id, size, None);
            }
            self.put(id, Entry::Empty);
            return;
        };
        if first {
            let size = Size {
                bytes: ENTRY_BYTES + f.bytes.len() + pick_bytes(&f.loaded),
                gpu: gpu_bytes(&f.loaded),
            };
            self.seen(id, size, Some(!f.rasters.is_empty()));
        }
        if let Some(d) = &f.loaded.drc
            && let Some(m) = d.bins.iter().map(sc_tiles::drc::Bin::total).max()
        {
            let e = self.bin_max.entry((id.0, id.1.z)).or_insert(0);
            *e = (*e).max(m);
        }
        if let Some(r) = &f.loaded.route {
            let m = r.max_value(self.heat.mode, self.heat.mask);
            let e = self.heat_max.entry(id.1.z).or_insert(0);
            *e = (*e).max(m);
        }
        if self.reupload.remove(&id) {
            // Its pick data stayed; the GPU lost its copy and takes the new decode.
            if let Some(Entry::Blob {
                pick: Some(pick), ..
            }) = self.cache.peek(&id)
            {
                let pick = Arc::clone(pick);
                if pick.route.is_some() {
                    self.replace_heat_upload(id, pick);
                } else {
                    self.pending.push(GpuOp::Upload(Arc::new(Upload {
                        loaded: pick,
                        rasters: f.rasters,
                        heat: self.heat,
                    })));
                }
            }
            return;
        }
        let held = matches!(self.cache.peek(&id), Some(Entry::Blob { .. }));
        if !held {
            self.put(
                id,
                Entry::Blob {
                    bytes: Arc::clone(&f.bytes),
                    pick: None,
                },
            );
        }
        if attach && !self.decoded.contains(&id) {
            let pick = Arc::new(f.loaded);
            let attached = self.cache.update(&id, |e| {
                if let Entry::Blob { pick: p, .. } = e {
                    *p = Some(Arc::clone(&pick));
                }
                e.size()
            });
            if attached {
                self.decoded.insert(id);
                self.pending.push(GpuOp::Upload(Arc::new(Upload {
                    loaded: pick,
                    rasters: f.rasters,
                    heat: self.heat,
                })));
                // The pick data counts too: back under the cap, the kept blobs aside.
                for k in self.cache.trim(&self.keep) {
                    self.gpu_evict(k);
                }
            }
        }
    }

    /// Counts a blob that arrived for the estimates: its bytes in the cache once it is kept,
    /// per group and level, per group and kind (`raster`: has a raster; `None` for an empty
    /// tile) and per group.
    fn seen(&mut self, id: Key, size: Size, raster: Option<bool>) {
        let add = |s: &mut Seen| {
            s.n += 1;
            s.bytes += size.bytes;
            s.gpu += size.gpu;
        };
        add(self.seen_level.entry((id.0, id.1.z)).or_default());
        add(self.seen_group.entry(id.0).or_default());
        if let Some(r) = raster {
            add(self.seen_kind.entry((id.0, r)).or_default());
        }
    }

    /// Drops the pick data of `id` (it left the kept set): the cache keeps its bytes and the GPU
    /// frees it.
    fn detach(&mut self, id: Key) {
        self.cache.update(&id, |e| {
            if let Entry::Blob { pick, .. } = e {
                *pick = None;
            }
            e.size()
        });
        self.gpu_evict(id);
    }

    /// A new view of the route map: the decoded route map tiles go to the GPU again from their
    /// pick data (they have no raster, so nothing is decoded again).
    fn set_heat_view(&mut self, v: crate::kit::overlay::heat::HeatView) {
        if self.heat == v {
            return;
        }
        self.heat = v;
        self.heat_max.clear();
        let keys: Vec<Key> = self
            .decoded
            .iter()
            .copied()
            .filter(|k| k.0 == ROUTE_GROUP)
            .collect();
        for k in keys {
            if let Some(Entry::Blob {
                pick: Some(pick), ..
            }) = self.cache.peek(&k)
            {
                let pick = Arc::clone(pick);
                if let Some(r) = &pick.route {
                    let e = self.heat_max.entry(k.1.z).or_insert(0);
                    *e = (*e).max(r.max_value(v.mode, v.mask));
                }
                self.replace_heat_upload(k, pick);
            }
        }
    }

    /// The GPU copy of the route map tile `k` is made again for the view `self.heat`: an upload
    /// of a resident key is ignored by the GPU, so the copy is freed first, and an upload of an
    /// older view that has not been handed out is dropped.
    fn replace_heat_upload(&mut self, k: Key, pick: Arc<Loaded>) {
        self.pending
            .retain(|op| !matches!(op, GpuOp::Upload(u) if u.key() == k));
        self.pending.push(GpuOp::Evict(k));
        self.pending.push(GpuOp::Upload(Arc::new(Upload {
            loaded: pick,
            rasters: Vec::new(),
            heat: self.heat,
        })));
    }

    /// The GPU was cleared: every decoded blob keeps its pick data (labels and picking go on) and
    /// is decoded again from its cached bytes for a new upload. The root of a group is asked
    /// first.
    fn reupload_decoded(&mut self) {
        self.pending.retain(|op| !matches!(op, GpuOp::Upload(_)));
        let mut keys: Vec<Key> = self.decoded.iter().copied().collect();
        keys.sort_unstable_by_key(|k| (k.1.z, k.1.x, k.1.y, k.0));
        for k in keys {
            if let Some(Entry::Blob { bytes, .. }) = self.cache.peek(&k) {
                let bytes = Arc::clone(bytes);
                self.reupload.insert(k);
                self.fetcher.request_decode(u64::from(k.1.z), k, &bytes);
            }
        }
    }

    /// Takes finished fetches into the cache. Returns how many arrived.
    fn poll(&mut self, now: f64) -> usize {
        let done = self.fetcher.poll();
        let n = done.len();
        for d in done {
            // A clock tree blob of a build that is not the one asked for now was in flight when
            // the build changed (after the group was dropped): it must not come into the cache.
            if is_lazy(d.key.0) && d.name != self.fetcher.lazy_name(d.key.0) {
                continue;
            }
            match d.result {
                Ok(f) => {
                    self.failed.remove(&d.key);
                    self.arrive(d.key, f);
                }
                Err(e) => {
                    self.errors += 1;
                    self.last_error = Some(e);
                    self.failed.insert(d.key, now);
                }
            }
        }
        n
    }

    fn slot(&self, id: Key) -> Slot {
        match self.cache.peek(&id) {
            None => Slot::Missing,
            Some(Entry::Empty) => Slot::Empty,
            Some(Entry::Blob { pick: None, .. }) => Slot::Cached,
            Some(Entry::Blob { pick: Some(_), .. }) => Slot::Loaded,
        }
    }

    /// The compressed bytes of `id` when they are cached and it is not decoded.
    fn cached_bytes(&self, id: Key) -> Option<Arc<[u8]>> {
        match self.cache.peek(&id) {
            Some(Entry::Blob { bytes, pick: None }) => Some(Arc::clone(bytes)),
            _ => None,
        }
    }

    /// Whether a blob that failed lately waits before it is asked for again.
    fn backing_off(&self, id: Key, now: f64) -> bool {
        self.failed.get(&id).is_some_and(|t| now - t < RETRY_AFTER)
    }

    /// Plans a frame: the needed tiles at the level of the scale, what to draw for each, and
    /// the requests to issue. `view_px` is the canvas size in physical pixels.
    fn plan(
        &mut self,
        cam: &Camera,
        view_px: [f64; 2],
        ppp: f64,
        now: f64,
        groups: &[u16],
    ) -> Plan {
        let world = self.meta.world;
        // Only the groups this archive has: another archive may lack a shown one, and a request
        // that names an unknown group is refused as a whole.
        let groups: Vec<u16> = groups
            .iter()
            .copied()
            .filter(|g| *g == sc_tiles::PLACEMENT || is_lazy(*g) || self.meta.groups.contains(g))
            .collect();
        let groups = groups.as_slice();
        let pxd = cam.scale * ppp;
        let half = [view_px[0] / 2.0 / pxd, view_px[1] / 2.0 / pxd];
        let view = [
            cam.center[0] - half[0],
            cam.center[1] - half[1],
            cam.center[0] + half[0],
            cam.center[1] + half[1],
        ];
        let (natural, natural_tiles) = cover(&world, view, pxd);
        let (z, mut tiles) = self.fit_level(&world, view, natural, natural_tiles, groups);
        let ts = world.tile_side(z) as f64;
        let dist = |t: &TileId| {
            let b = t.bounds(&world);
            let dx = b[0] as f64 + ts / 2.0 - cam.center[0];
            let dy = b[1] as f64 + ts / 2.0 - cam.center[1];
            dx * dx + dy * dy
        };
        tiles.sort_by(|a, b| dist(a).total_cmp(&dist(b)));
        // Said only once a blob has been seen: before, the cut rests on priors alone.
        let reduced = if self.seen_group.is_empty() {
            0
        } else {
            natural - z
        };
        let root = TileId { z: 0, x: 0, y: 0 };
        // Every ancestor of the needed tiles up to the root, finest first: they are kept and
        // decoded too, so a pan back or a zoom out draws from a close ancestor, not the root.
        let ancestors = ancestors_of(&tiles);
        let mut visible: HashSet<TileId> = tiles.iter().copied().collect();
        visible.extend(ancestors.iter().copied());
        visible.insert(root);
        self.fetcher.retain_visible(&visible);

        let mut draws = Vec::new();
        // The requests of the frame go to the queue together, so that a worker takes the groups
        // of a tile in one message.
        let mut asks: Vec<(u64, Key)> = Vec::new();
        // The decodes of blobs whose bytes are cached: no request to the source.
        let mut decodes: Vec<(u64, Key, Arc<[u8]>)> = Vec::new();
        let (mut no_hole, mut sharp) = (true, true);
        // Every tile that is not drawn from itself waits after a failure.
        let mut waits_only_on_failures = true;
        for (group, (rank, t)) in groups
            .iter()
            .flat_map(|g| tiles.iter().enumerate().map(move |x| (*g, x)))
        {
            let fb = fallback(*t, &|id| self.slot((group, id)));
            // A tile that is not decoded is drawn from its children while every child on screen
            // is known and one is decoded (they stay from the plan before a zoom out), else from
            // its nearest decoded ancestor.
            let kids = if matches!(fb, Fallback::Ancestor(_) | Fallback::Hole) && t.z < world.zmax {
                let shown: Vec<(TileId, Slot)> = children(*t)
                    .into_iter()
                    .filter(|c| {
                        let k = clip_px(c.bounds(&world), cam.center, pxd, view_px);
                        k[2] > k[0] && k[3] > k[1]
                    })
                    .map(|c| (c, self.slot((group, c))))
                    .collect();
                (shown
                    .iter()
                    .all(|(_, s)| matches!(s, Slot::Loaded | Slot::Empty))
                    && shown.iter().any(|(_, s)| *s == Slot::Loaded))
                .then(|| {
                    shown
                        .iter()
                        .filter(|(_, s)| *s == Slot::Loaded)
                        .map(|(c, _)| *c)
                        .collect::<Vec<_>>()
                })
            } else {
                None
            };
            let source = match fb {
                _ if kids.is_some() => None,
                Fallback::Own => Some(*t),
                Fallback::Ancestor(a) => Some(a),
                Fallback::Nothing | Fallback::Hole => None,
            };
            if fb != Fallback::Own && fb != Fallback::Nothing {
                sharp = false;
                if !self.backing_off((group, *t), now) {
                    waits_only_on_failures = false;
                }
            }
            if fb == Fallback::Hole && kids.is_none() {
                no_hole = false;
                self.ask(0, (group, root), now, &mut asks, &mut decodes);
            }
            if fb != Fallback::Own && fb != Fallback::Nothing {
                self.ask(1 + rank as u64, (group, *t), now, &mut asks, &mut decodes);
            }
            // (source, area): the tile or its ancestor over the tile, or each child over itself.
            let parts: Vec<(TileId, TileId)> = match (&kids, source) {
                (Some(k), _) => k.iter().map(|c| (*c, *c)).collect(),
                (None, Some(src)) => vec![(src, *t)],
                (None, None) => Vec::new(),
            };
            for (src, area) in parts {
                let sb = src.bounds(&world);
                let ab = area.bounds(&world);
                let clip = clip_px(ab, cam.center, pxd, view_px);
                if clip[2] <= clip[0] || clip[3] <= clip[1] {
                    continue;
                }
                draws.push(Draw {
                    group,
                    source: src,
                    area,
                    clip,
                    offset: split_offset(sb, cam.center).0,
                    offset_lo: split_offset(sb, cam.center).1,
                    tile_size: (sb[2] - sb[0]) as f32,
                });
                let _ = self.cache.get(&(group, src));
            }
        }
        // The placement group is drawn under the technology layers, which go bottom to top;
        // within a group the coarse sources come first, so a finer tile drawn later never sits
        // under a coarser one.
        draws.sort_by_key(|d| (group_rank(d.group), d.source.z));
        // What this frame uses stays in the cache until a later plan says otherwise.
        let mut view_keep: HashSet<Key> = HashSet::new();
        for g in groups {
            view_keep.insert((*g, root));
            view_keep.extend(tiles.iter().map(|t| (*g, *t)));
            // The ancestors are asked for once the tiles of the view are in (the plan is sharp),
            // the finer first, so they never delay the view.
            for a in &ancestors {
                view_keep.insert((*g, *a));
                if sharp {
                    let prio = 1 + tiles.len() as u64 + u64::from(z - a.z);
                    self.ask(prio, (*g, *a), now, &mut asks, &mut decodes);
                }
            }
        }
        let mut keep = view_keep.clone();
        keep.extend(draws.iter().map(|d| (d.group, d.source)));
        self.view_keep = view_keep;
        // A plan keeps what it draws (the stand-ins of a zoom: ancestors, or children by the
        // rule above) and the ancestors of its tiles. Until the view is settled the blobs of the
        // last settled plan stay kept and decoded too, so a return to that view before the new
        // one is sharp draws it from itself: at most the kept sets of two plans at once. A view
        // that cannot get sharper (its other tiles wait after a failure) settles too, so an old
        // set is not held for good.
        self.settled = sharp || (no_hole && waits_only_on_failures);
        if self.settled {
            self.sharp_keep.clone_from(&keep);
        } else {
            keep.extend(self.sharp_keep.iter().copied());
        }
        self.keep = keep;
        // A kept blob whose GPU copy went with a clear is decoded again until its upload is in;
        // its decode may have been dropped from the queue since.
        let mut again: Vec<Key> = self
            .reupload
            .iter()
            .filter(|k| self.keep.contains(k))
            .copied()
            .collect();
        again.sort_unstable_by_key(|k| (k.1.z, k.1.x, k.1.y, k.0));
        for k in again {
            if self.fetcher.pending(k) || self.backing_off(k, now) {
                continue;
            }
            if let Some(Entry::Blob { bytes, .. }) = self.cache.peek(&k) {
                decodes.push((u64::from(k.1.z), k, Arc::clone(bytes)));
            }
        }
        self.last_needed.clone_from(&tiles);
        // A decoded blob that left the kept set gives up its pick data and its GPU copy; this
        // walks the decoded set, which is at most the last kept set.
        let gone: Vec<Key> = self
            .decoded
            .iter()
            .filter(|k| !self.keep.contains(k))
            .copied()
            .collect();
        for k in gone {
            self.detach(k);
        }
        let evicted = self.cache.trim(&self.keep);
        for k in evicted {
            self.gpu_evict(k);
        }
        self.requested += self.fetcher.request_all(&asks) as u64;
        for (prio, key, bytes) in &decodes {
            self.fetcher.request_decode(*prio, *key, bytes);
        }
        Plan {
            z,
            needed: tiles,
            draws,
            no_hole,
            sharp,
            reduced,
            px_per_dbu: pxd,
        }
    }

    /// Queues what `key` needs to be decoded: a request to the source when it is missing, a
    /// decode of its cached bytes when it is not decoded; nothing while it is asked for or
    /// waits after a failure.
    fn ask(
        &self,
        prio: u64,
        key: Key,
        now: f64,
        asks: &mut Vec<(u64, Key)>,
        decodes: &mut Vec<(u64, Key, Arc<[u8]>)>,
    ) {
        if self.fetcher.pending(key) || self.backing_off(key, now) {
            return;
        }
        match self.slot(key) {
            Slot::Missing => asks.push((prio, key)),
            Slot::Cached => {
                if let Some(b) = self.cached_bytes(key) {
                    decodes.push((prio, key, b));
                }
            }
            Slot::Empty | Slot::Loaded => {}
        }
    }

    /// The size to plan for one blob of `group` at level `z`: the mean of the blobs seen there,
    /// else of the blobs of the group of the same kind (the archive tells the size of the
    /// features of a group, and a level is a raster where they would be under two pixels), else
    /// a prior. A group the archive gives no size for takes the mean of all its blobs seen.
    fn blob_estimate(&self, world: &World, group: u16, z: u8) -> Size {
        if let Some(m) = mean(self.seen_level.get(&(group, z))) {
            return m;
        }
        let tech = if group == sc_tiles::PLACEMENT {
            sc_tiles::Layer::NONE
        } else {
            group
        };
        let dim = self
            .meta
            .sizes
            .iter()
            .filter(|s| s.0 == tech)
            .map(|s| i64::from(s.2[0].min(s.2[1])))
            .min();
        match dim {
            Some(d) => {
                let raster = d * sc_tiles::TILE_PX < sc_tiles::MIN_VECTOR_PX * world.tile_side(z);
                mean(self.seen_kind.get(&(group, raster))).unwrap_or(if raster {
                    RASTER_PRIOR
                } else {
                    VECTOR_PRIOR
                })
            }
            None => mean(self.seen_group.get(&group)).unwrap_or(RASTER_PRIOR),
        }
    }

    /// Bytes of the blobs of the last plan's own view (without the children it drew for a zoom
    /// out and the blobs it keeps from the last settled plan) that are in the cache.
    fn kept_bytes(&self) -> usize {
        self.view_keep
            .iter()
            .filter_map(|k| self.cache.bytes_of(k))
            .sum()
    }

    /// The GPU bytes of the decoded blobs of the last plan's own view (the others have no GPU
    /// copy).
    fn kept_gpu_bytes(&self) -> usize {
        self.view_keep
            .iter()
            .filter_map(|k| match self.cache.peek(k) {
                Some(Entry::Blob { pick: Some(l), .. }) => Some(gpu_bytes(l)),
                _ => None,
            })
            .sum()
    }

    /// The level to plan at and its tiles: the natural level of the scale, or a coarser one
    /// while the estimate of the plan is over half of the cap (see [`cache_budget`]).
    fn fit_level(
        &mut self,
        world: &World,
        view: [f64; 4],
        natural: u8,
        natural_tiles: Vec<TileId>,
        groups: &[u16],
    ) -> (u8, Vec<TileId>) {
        let cap = self.cache.cap();
        // The most tiles a view of this size covers at a level, wherever it is.
        let tiles_at = |z: u8| -> usize {
            let ts = world.tile_side(z) as f64;
            let axis = |lo: f64, hi: f64| ((hi - lo) / ts).floor() as usize + 2;
            let all = 1usize << z;
            axis(view[0], view[2])
                .min(all)
                .saturating_mul(axis(view[1], view[3]).min(all))
        };
        // The larger of the bytes in the cache and the bytes on the GPU of a plan at a level: the
        // cut keeps both under half of the cap.
        // A plan at `z` keeps the tiles of the view at `z` and their ancestors: at each level
        // above at most the tiles a view covers there.
        let cost = |z: u8| -> usize {
            let mut sum = (0usize, 0usize);
            for a in 0..=z {
                let per_tile = groups
                    .iter()
                    .map(|g| self.blob_estimate(world, *g, a))
                    .fold((0usize, 0usize), |a, s| {
                        (a.0.saturating_add(s.bytes), a.1.saturating_add(s.gpu))
                    });
                let n = tiles_at(a);
                sum.0 = sum.0.saturating_add(n.saturating_mul(per_tile.0));
                sum.1 = sum.1.saturating_add(n.saturating_mul(per_tile.1));
            }
            sum.0.max(sum.1)
        };
        let prev = self.cut.filter(|c| c.natural == natural);
        let mut max = prev.map_or(natural, |c| c.max);
        let mut level = prev.map_or(natural, |c| c.level);
        if let Some(c) = prev
            && c.level > 0
            && (self.kept_bytes() > cap / 2 || self.kept_gpu_bytes() > cap / 2)
        {
            // The real bytes of the last plan say the estimate was low.
            max = max.min(c.level - 1);
        }
        level = level.min(max);
        while level > 0 && cost(level) > cap / 2 {
            level -= 1;
        }
        while level < natural.min(max) && cost(level + 1) <= cap / 8 * 3 {
            level += 1;
        }
        self.cut = Some(Cut {
            natural,
            level,
            max,
        });
        if level == natural {
            (level, natural_tiles)
        } else {
            (level, cover(world, view, world.px_per_dbu(level)).1)
        }
    }
}

/// What the memory of a pyramid holds, for the measurement.
#[cfg_attr(
    not(test),
    allow(dead_code, reason = "read by the measurement of the render tests")
)]
#[derive(Clone, Copy, Debug)]
pub struct MemoryStats {
    /// The cap of the cache in bytes.
    pub cap: usize,
    /// The bytes the cache counts.
    pub cache_bytes: usize,
    /// The blobs in the cache (decoded, compressed or known empty).
    pub entries: usize,
    /// The bytes of decoded tile data held on the CPU.
    pub decoded_cpu_bytes: usize,
    /// The compressed bytes held.
    pub compressed_bytes: usize,
}

/// The viewer core: the pyramid on screen, the one that is being fetched to replace it, and
/// the source of both. No GPU.
///
/// A new content id never shows a hole: its tiles are fetched in the background (the tiles whose
/// bytes did not change are taken from the old pyramid) and it replaces the old one in one step
/// when the whole view is covered by it.
pub struct Core {
    active: Pyramid,
    staging: Option<Pyramid>,
    /// The groups that are shown, in paint order. Only these are fetched and drawn.
    groups: Vec<u16>,
    source: Arc<dyn TileSource>,
    workers: usize,
    cap: usize,
    repaint: Arc<dyn Fn() + Send + Sync>,
    /// Operations sent to the GPU and not yet acknowledged, with the number of the list that
    /// first carried them.
    outbox: Vec<(GpuOp, Option<u64>)>,
    /// The most operations that wait for an answer before the GPU is cleared: [`OUTBOX_MAX`].
    outbox_max: usize,
    gpu_cid: Arc<str>,
    /// The name each group built on request is asked for under.
    lazy: std::collections::BTreeMap<u16, String>,
    gpu_seq: u64,
    gpu_ack: Arc<AtomicU64>,
    /// Switches finished.
    pub switches: u64,
}

impl Core {
    /// A core over `source` showing the pyramid `meta`, with a cache of `cap` bytes.
    #[must_use]
    pub fn new(
        source: Arc<dyn TileSource>,
        meta: ClientMeta,
        workers: usize,
        cap: usize,
        repaint: Arc<dyn Fn() + Send + Sync>,
    ) -> Core {
        let fetcher = Fetcher::new(&source, &meta.cid, workers, &repaint);
        Core {
            gpu_cid: Arc::from(meta.cid.as_str()),
            lazy: std::collections::BTreeMap::new(),
            active: Pyramid::new(meta, fetcher, cap),
            staging: None,
            groups: vec![sc_tiles::PLACEMENT],
            source,
            workers,
            cap,
            repaint,
            outbox: Vec::new(),
            outbox_max: OUTBOX_MAX,
            gpu_seq: 0,
            gpu_ack: Arc::new(AtomicU64::new(0)),
            switches: 0,
        }
    }

    /// Names the build of the timer the clock tree group is asked for. Another build than the one
    /// held drops every clock tree blob of both pyramids (and the GPU frees them), so a tile of an
    /// older build is never drawn.
    pub fn set_ctree_build(&mut self, build: Option<u64>) {
        self.set_lazy(CTREE_GROUP, build.map(|b| format!("ctree-{b}")).as_deref());
    }

    /// Names what a group built on request is asked for under (none: it is not asked for).
    /// Another name than the one held drops every blob of the group of both pyramids (and the
    /// GPU frees them), so a tile of another build or scope is never drawn.
    pub fn set_lazy(&mut self, group: u16, name: Option<&str>) {
        if self.lazy.get(&group).map(String::as_str) == name {
            return;
        }
        match name {
            Some(n) => {
                self.lazy.insert(group, n.to_owned());
            }
            None => {
                self.lazy.remove(&group);
            }
        }
        for p in std::iter::once(&mut self.active).chain(self.staging.as_mut()) {
            p.fetcher.set_lazy(group, name.map(str::to_owned));
            p.drop_group(group);
        }
    }

    /// The largest bin total of the rule check bin group `group` at level `z` among every bin tile
    /// of the pyramid on screen that arrived, kept or not (the legend of the bins), in O(1).
    #[must_use]
    pub fn bin_max(&self, group: u16, z: u8) -> Option<u64> {
        self.active.bin_max.get(&(group, z)).copied()
    }

    /// The GPU state is new (a snapshot paints each frame with a fresh one): every decoded blob is
    /// uploaded again from its cached bytes, as after a cleared GPU. The pick data stays.
    #[cfg(any(test, not(target_arch = "wasm32")))]
    pub fn gpu_lost(&mut self) {
        for p in std::iter::once(&mut self.active).chain(self.staging.as_mut()) {
            p.reupload_decoded();
        }
    }

    /// A small outbox, for a test of a view with more tiles than it holds.
    #[cfg(test)]
    pub fn set_outbox_max(&mut self, n: usize) {
        self.outbox_max = n;
    }

    /// Decodes for an upload after [`Core::gpu_lost`] are still on their way.
    #[cfg(any(test, not(target_arch = "wasm32")))]
    #[must_use]
    pub fn reuploading(&self) -> bool {
        !self.active.reupload.is_empty()
    }

    /// The largest value of the decoded route map tiles of level `z` of the pyramid on screen in
    /// the view set (the legend of the route map), in O(1).
    #[must_use]
    pub fn heat_max(&self, z: u8) -> Option<u64> {
        self.active.heat_max.get(&z).copied()
    }

    /// Sets what the route map tiles are drawn as. A change gives every decoded route map tile to
    /// the GPU again as the new view; the pick data stays.
    pub fn set_heat_view(&mut self, v: crate::kit::overlay::heat::HeatView) {
        for p in std::iter::once(&mut self.active).chain(self.staging.as_mut()) {
            p.set_heat_view(v);
        }
    }

    /// The bytes the tile cache on screen really holds for group `group`.
    #[must_use]
    pub fn group_cache_bytes(&self, group: u16) -> u64 {
        self.active.cache.class_bytes(u64::from(group)) as u64
    }

    /// The tiles of `groups` that the view of the last plan needs, and how many of them are known:
    /// in the cache (decoded, compressed or empty) or under a known empty ancestor, which the plan
    /// draws as empty and never asks for. The first is `groups.len()` times the tiles of the view.
    #[must_use]
    pub fn view_tiles(&self, groups: &[u16]) -> (usize, usize) {
        let needed = &self.active.last_needed;
        let p = &self.active;
        let known = groups
            .iter()
            .map(|g| {
                needed
                    .iter()
                    .filter(|t| {
                        p.cache.peek(&(*g, **t)).is_some()
                            || fallback(**t, &|id| p.slot((*g, id))) == Fallback::Nothing
                    })
                    .count()
            })
            .sum();
        (needed.len() * groups.len(), known)
    }

    /// Chooses the groups that are shown: the placement layers and the technology layers in
    /// `groups`. A group that is not shown is neither fetched nor drawn; one that is switched on
    /// is fetched with the usual priority, an ancestor drawn meanwhile.
    pub fn set_groups(&mut self, groups: &[u16]) {
        let mut v: Vec<u16> = groups.to_vec();
        v.sort_by_key(|g| group_rank(*g));
        v.dedup();
        self.groups = v;
    }

    /// The groups that are shown, in paint order.
    #[cfg(test)]
    #[must_use]
    pub fn groups(&self) -> &[u16] {
        &self.groups
    }

    /// The pyramid on screen.
    #[must_use]
    pub fn meta(&self) -> &ClientMeta {
        &self.active.meta
    }

    /// The world of the pyramid on screen.
    #[must_use]
    pub fn world(&self) -> World {
        self.active.meta.world
    }

    /// The content id on screen.
    #[must_use]
    pub fn active_cid(&self) -> &str {
        &self.active.meta.cid
    }

    /// The content id that is being fetched to replace it.
    #[must_use]
    pub fn staging_cid(&self) -> Option<&str> {
        self.staging.as_ref().map(|s| s.meta.cid.as_str())
    }

    /// The pyramid on screen, for statistics.
    #[must_use]
    pub fn pyramid(&self) -> &Pyramid {
        &self.active
    }

    /// Bytes in the cache of the pyramid on screen.
    #[must_use]
    pub fn cache_bytes(&self) -> usize {
        self.active.cache.used()
    }

    /// Tiles in the cache of the pyramid on screen.
    #[must_use]
    pub fn cache_len(&self) -> usize {
        self.active.cache.len()
    }

    /// What the memory of the pyramid on screen holds.
    #[must_use]
    #[cfg_attr(
        not(test),
        allow(dead_code, reason = "read by the measurement of the render tests")
    )]
    pub fn memory(&self) -> MemoryStats {
        let c = &self.active.cache;
        let (mut decoded_cpu_bytes, mut compressed_bytes) = (0, 0);
        for k in c.keys() {
            if let Some(Entry::Blob { bytes, pick }) = c.peek(k) {
                compressed_bytes += bytes.len();
                decoded_cpu_bytes += pick.as_deref().map_or(0, pick_bytes);
            }
        }
        // The rasters of the uploads that the GPU has not acknowledged yet.
        decoded_cpu_bytes += self
            .outbox
            .iter()
            .map(|(op, _)| op)
            .chain(&self.active.pending)
            .filter_map(|op| match op {
                GpuOp::Upload(u) => Some(u.rasters.len() * sc_tiles::RASTER_BYTES),
                _ => None,
            })
            .sum::<usize>();
        MemoryStats {
            cap: c.cap(),
            cache_bytes: c.used(),
            entries: c.len(),
            decoded_cpu_bytes,
            compressed_bytes,
        }
    }

    /// Starts to fetch the pyramid `meta` in the background. `changed` lists the tiles whose
    /// bytes differ from the pyramid on screen (`None`: any may differ); the others are taken
    /// from it without a request.
    pub fn begin_switch(&mut self, meta: ClientMeta, changed: Option<&[TileId]>) {
        if meta.cid == self.active.meta.cid || self.staging_cid() == Some(meta.cid.as_str()) {
            return;
        }
        let same_grid = meta.world == self.active.meta.world;
        let fetcher = Fetcher::new(&self.source, &meta.cid, self.workers, &self.repaint);
        for (g, n) in &self.lazy {
            fetcher.set_lazy(*g, Some(n.clone()));
        }
        let mut staging = Pyramid::new(meta, fetcher, self.cap);
        if let (true, Some(changed)) = (same_grid, changed) {
            // The blobs that are taken over arrive as bytes only: the sizes seen so far stand for
            // them in the estimates of the plan.
            staging.seen_level.clone_from(&self.active.seen_level);
            staging.seen_kind.clone_from(&self.active.seen_kind);
            staging.seen_group.clone_from(&self.active.seen_group);
            let changed: HashSet<TileId> = changed.iter().copied().collect();
            let keep: Vec<(Key, Entry)> = self
                .active
                .cache
                .keys()
                .filter(|key| !changed.contains(&key.1))
                .filter_map(|key| {
                    // The compressed bytes only: the new pyramid decodes what it keeps.
                    self.active.cache.peek(key).map(|e| match e {
                        Entry::Empty => (*key, Entry::Empty),
                        Entry::Blob { bytes, .. } => (
                            *key,
                            Entry::Blob {
                                bytes: Arc::clone(bytes),
                                pick: None,
                            },
                        ),
                    })
                })
                .collect();
            for (id, entry) in keep {
                staging.put(id, entry);
            }
        }
        self.staging = Some(staging);
    }

    /// Takes finished fetches into the caches. Returns how many arrived.
    pub fn poll(&mut self, now: f64) -> usize {
        let n = self.active.poll(now);
        n + self.staging.as_mut().map_or(0, |s| s.poll(now))
    }

    /// Puts a tile or an empty marker straight into the cache on screen as if it had arrived for
    /// the kept set (tests): its encoded bytes, and its decode attached until a plan that does
    /// not keep it.
    #[cfg(test)]
    pub fn insert(&mut self, id: TileId, tile: Option<Tile>) {
        self.insert_in(sc_tiles::PLACEMENT, id, tile);
    }

    /// [`Core::insert`] for a group.
    #[cfg(test)]
    pub fn insert_in(&mut self, group: u16, id: TileId, tile: Option<Tile>) {
        let fetched = tile.map(|t| {
            fetch::decode_blob(group, id, sc_tiles::encode(&t).into())
                .expect("an encoded tile decodes")
        });
        self.active.take((group, id), fetched, true);
    }

    /// The decoded blob of a group on screen (its pick data), marking it used. Only the blobs of
    /// the kept set are decoded.
    pub fn loaded(&mut self, group: u16, id: TileId) -> Option<Arc<Loaded>> {
        match self.active.cache.get(&(group, id)) {
            Some(Entry::Blob { pick: Some(l), .. }) => Some(Arc::clone(l)),
            _ => None,
        }
    }

    /// Plans a frame for the pyramid on screen. A pyramid that is being fetched is planned
    /// with the same camera, so its requests follow the view, and it replaces the one on screen
    /// when it covers the whole view (every needed tile known).
    pub fn plan(&mut self, cam: &Camera, view_px: [f64; 2], ppp: f64, now: f64) -> Plan {
        if let Some(staging) = &mut self.staging {
            let sp = staging.plan(cam, view_px, ppp, now, &self.groups);
            if sp.sharp
                && let Some(new) = self.staging.take()
            {
                let old = std::mem::replace(&mut self.active, new);
                drop(old);
                // The GPU drops everything and takes the new pyramid in one list: the uploads of
                // the blobs it decoded while it was fetched.
                self.outbox.clear();
                self.gpu_cid = Arc::from(self.active.meta.cid.as_str());
                let ops = std::mem::take(&mut self.active.pending);
                self.active.pending = std::iter::once(GpuOp::Clear).chain(ops).collect();
                self.switches += 1;
            }
        }
        self.active.plan(cam, view_px, ppp, now, &self.groups)
    }

    /// What the GPU has to do now: every operation it has not acknowledged, in order. Call it
    /// once per frame that paints; the callback built from it must store `seq` in `ack` when it
    /// has applied the list (see [`Residency::apply_sized`]).
    pub fn take_gpu_work(&mut self) -> GpuWork {
        let acked = self.gpu_ack.load(Ordering::SeqCst);
        self.outbox
            .retain(|(_, sent)| sent.is_none_or(|n| n > acked));
        self.outbox
            .extend(self.active.pending.drain(..).map(|op| (op, None)));
        // An upload followed by the free of its blob is dropped with its rasters: the free still
        // goes, so the GPU ends the same. This walks the outbox once.
        let mut freed: HashSet<Key> = HashSet::new();
        let mut i = self.outbox.len();
        let mut drop = vec![false; i];
        while i > 0 {
            i -= 1;
            match &self.outbox[i].0 {
                GpuOp::Evict(k) => {
                    freed.insert(*k);
                }
                GpuOp::Upload(u) => drop[i] = freed.contains(&u.key()),
                GpuOp::Clear => freed.clear(),
            }
        }
        let mut it = drop.into_iter();
        self.outbox.retain(|_| !it.next().unwrap_or(false));
        // Only what was sent before counts: a view of many tiles sends a long list once, and a GPU
        // that answers has it before the next one.
        let unanswered = self.outbox.iter().filter(|(_, n)| n.is_some()).count();
        if unanswered > self.outbox_max {
            // A GPU that does not answer is cleared instead; the decoded blobs keep their pick data
            // and are decoded again from the cached bytes for their uploads.
            self.outbox.clear();
            self.outbox.push((GpuOp::Clear, None));
            self.active.reupload_decoded();
        }
        self.gpu_seq += 1;
        for (_, sent) in &mut self.outbox {
            sent.get_or_insert(self.gpu_seq);
        }
        GpuWork {
            cid: Arc::clone(&self.gpu_cid),
            seq: self.gpu_seq,
            ops: self.outbox.iter().map(|(op, _)| op.clone()).collect(),
            ack: Arc::clone(&self.gpu_ack),
        }
    }
}

/// The kind name and row number of an object id.
#[must_use]
pub fn describe(object: u64) -> (&'static str, u32) {
    let kind = match object >> 56 {
        1 => "Row",
        2 => "Instance",
        3 => "Pin",
        4 => "IoPin",
        5 => "Blockage",
        6 | 7 => "Wire",
        8 | 9 => "Via",
        10 => "Obstruction",
        _ => "Object",
    };
    (kind, (object & 0xffff_ffff) as u32)
}

/// The net of a wire or a via (the row of its object id); `None` for any other object.
#[must_use]
pub fn net_of(object: u64) -> Option<u32> {
    matches!(describe(object).0, "Wire" | "Via").then(|| describe(object).1)
}

/// The slot of a kind in the draw order ([`gpu::ORDER`]); labels have none.
#[must_use]
pub fn slot_of(kind: Kind) -> Option<usize> {
    gpu::ORDER.iter().position(|k| *k == kind)
}

/// The slot of the global switch of `kind`: the enclosures of a via follow the switch of vias,
/// and special wiring the switch of the regular wiring it is the counterpart of.
fn switch_slot(kind: Kind) -> Option<usize> {
    match kind.regular() {
        Kind::ViaBelow | Kind::ViaAbove => slot_of(Kind::Vias),
        k => slot_of(k),
    }
}

/// What is switched on: the drawn kinds, the technology layers (groups of tiles) and, per
/// technology layer, the kinds that are switched off. It decides what is drawn and what is picked;
/// only the layers decide what is fetched.
#[derive(Clone, Debug, PartialEq)]
pub struct Visibility {
    /// The drawn kinds, by [`gpu::ORDER`] slot.
    pub mask: [bool; gpu::SLOTS],
    /// The technology layers that are on.
    pub tech_on: std::collections::BTreeSet<u16>,
    /// The kinds that are off on a technology layer.
    pub tech_off: std::collections::BTreeSet<(u16, Kind)>,
    /// Regular wiring and its vias are drawn and picked.
    pub signal: bool,
    /// Special wiring (power grid, stripes, rings) and its vias are drawn and picked.
    pub power: bool,
    /// The obstructions of the layers are drawn (on top of the layer and kind switches).
    pub obstructions: bool,
    /// The kinds that picking and snapping see, by [`gpu::ORDER`] slot (the selectable column of
    /// the placement rows). A kind that is not shown is never seen.
    pub pick_mask: [bool; gpu::SLOTS],
    /// The technology layers that picking and snapping ignore although they are drawn.
    pub unpick: std::collections::BTreeSet<u16>,
    /// The kinds of a technology layer that picking and snapping ignore.
    pub unpick_kinds: std::collections::BTreeSet<(u16, Kind)>,
}

impl Visibility {
    /// True when `kind` of the blob `group` is drawn and can be picked. Special wiring follows the
    /// switches of its regular counterpart and, on top of them, the Power switch; regular wiring
    /// the Signal switch, and obstructions the Obstructions switch.
    #[must_use]
    pub fn shows(&self, group: u16, kind: Kind) -> bool {
        let regular = kind.regular();
        let class = if kind.is_special() {
            self.power
        } else if matches!(
            kind,
            Kind::Wires | Kind::Vias | Kind::ViaBelow | Kind::ViaAbove
        ) {
            self.signal
        } else if kind == Kind::Obstructions {
            self.obstructions
        } else {
            true
        };
        class
            && (owned_by_layer(group, kind) || switch_slot(kind).is_some_and(|s| self.mask[s]))
            && (group == sc_tiles::PLACEMENT
                || (self.tech_on.contains(&group)
                    && !self.tech_off.contains(&(group, sub_kind(regular)))))
    }

    /// True when some drawn kind or layer is not selectable (the tip of the canvas looks for
    /// them only then).
    #[must_use]
    pub fn any_unpickable(&self) -> bool {
        self.pick_mask.iter().any(|p| !p)
            || !self.unpick.is_empty()
            || !self.unpick_kinds.is_empty()
    }

    /// True when picking and snapping see `kind` of the blob `group`: it is drawn and it is
    /// selectable. This is the one place that decides what a pick, a snap or a selection box hits.
    #[must_use]
    pub fn pickable(&self, group: u16, kind: Kind) -> bool {
        self.shows(group, kind)
            && (owned_by_layer(group, kind) || switch_slot(kind).is_some_and(|s| self.pick_mask[s]))
            && (group == sc_tiles::PLACEMENT
                || (!self.unpick.contains(&group)
                    && !self
                        .unpick_kinds
                        .contains(&(group, sub_kind(kind.regular())))))
    }
}

/// A cell pin shape on a technology layer is drawn and picked by the Pins kind of that layer; the
/// Placement row Pins decides only the pin shapes of the placement group. (The I/O pins keep their
/// Placement row: a layer has no kind of its own for them.)
fn owned_by_layer(group: u16, kind: Kind) -> bool {
    group != sc_tiles::PLACEMENT && kind == Kind::Pins
}

/// The switch of a kind on a technology layer: the enclosures of a via follow the vias.
fn sub_kind(kind: Kind) -> Kind {
    match kind {
        Kind::ViaBelow | Kind::ViaAbove => Kind::Vias,
        k => k,
    }
}

/// The feature under `p` (DBU), preferring pins, then I/O pins, vias, wires, instances, macros,
/// blockages, rows (special wiring before the regular wiring it is drawn over), among the kinds
/// `shows` accepts. A tolerance widens every rectangle so tiny pins can be hit. Obstructions
/// have no object and are not picked.
#[must_use]
pub fn pick(tile: &Tile, p: [f64; 2], tol: f64, shows: &dyn Fn(Kind) -> bool) -> Option<Feature> {
    for kind in [
        Kind::Pins,
        Kind::IoPins,
        Kind::SpecialVias,
        Kind::Vias,
        Kind::SpecialViaBelow,
        Kind::ViaBelow,
        Kind::SpecialViaAbove,
        Kind::ViaAbove,
        Kind::SpecialWires,
        Kind::Wires,
        Kind::Instances,
        Kind::IoCells,
        Kind::Macros,
        Kind::Blockages,
        Kind::Rows,
    ] {
        if !shows(kind) {
            continue;
        }
        for (l, feats) in &tile.vectors {
            if l.kind != kind {
                continue;
            }
            // Later features are drawn on top.
            for f in feats.iter().rev() {
                let r = f.rect;
                if p[0] >= f64::from(r[0]) - tol
                    && p[0] < f64::from(r[2]) + tol
                    && p[1] >= f64::from(r[1]) - tol
                    && p[1] < f64::from(r[3]) + tol
                {
                    return Some(*f);
                }
            }
        }
    }
    None
}

#[cfg(any(test, not(target_arch = "wasm32")))]
pub(crate) mod offscreen;
#[cfg(test)]
mod render;
#[cfg(test)]
mod tests;
