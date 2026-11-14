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
pub use source::{CachedSource, DiskCache, HttpSource, TileSource, valid_cid};

/// The least byte cap of the tile cache of a pyramid.
pub const CACHE_FLOOR: usize = 256 << 20;
/// The largest byte cap of the tile cache of a pyramid.
pub const CACHE_CEILING: usize = 4 << 30;

/// The byte cap of the tile cache of a pyramid on a machine with `installed` bytes of memory:
/// a sixteenth of it, at least [`CACHE_FLOOR`] and at most [`CACHE_CEILING`]. A machine whose
/// memory cannot be read (`None`) gets the floor.
///
/// Memory bound of one pyramid. The cache holds the compressed bytes of each blob as it arrived,
/// and the blobs of the last plan (its tiles in every shown group, the stand-ins drawn for them
/// and the root of every group: the kept set) also hold what the window reads of them, the
/// vectors and labels of one decode (the pick data, never a raster sample); the cache counts
/// both. A kept blob is never evicted; every other blob is, least recently used first, so the
/// cache holds `max(cap, kept bytes)`. A plan is cut to a coarser level until its estimate is
/// at most `cap / 2` (per group and level: the mean of the blobs seen, compressed bytes and pick
/// data, else the mean of the same kind of blob, raster or vector, else a prior), and every plan
/// checks the real bytes of the previous plan's kept blobs and cuts one more level when they
/// exceed `cap / 2`. So, once a plan has been checked, the kept bytes are at most `cap / 2`, and
/// the cache is at most `cap`. Between two plans only the blobs that arrived since the last one
/// are added, and each blob of a plan is asked for once, so the transient excess is the blobs
/// of one plan. The one exception is level 0, the floor of the cut: a tile and its root are the
/// same blob, so the kept set there is one blob per shown group, whatever its size.
///
/// A decoded blob goes to the GPU with its rasters in one upload, which the core drops once the
/// GPU has acknowledged it: the rasters are on the CPU only between the decode and that
/// acknowledgement. The GPU holds the decoded blobs of the kept set and nothing else (a blob
/// that leaves the kept set is freed in the same list of work), so its bytes are bounded by the
/// kept set: at most the shown groups times twice the most tiles a view of the canvas needs at
/// the level plus one root each, each with its instances (16 bytes a rectangle, less than its
/// pick data) and one texture of [`sc_tiles::RASTER_BYTES`] per kind that is a raster.
#[must_use]
pub fn cache_budget(installed: Option<u64>) -> usize {
    installed.map_or(CACHE_FLOOR, |b| {
        usize::try_from(b / 16)
            .unwrap_or(usize::MAX)
            .clamp(CACHE_FLOOR, CACHE_CEILING)
    })
}

/// The memory installed in this machine in bytes, `None` when it cannot be read.
#[must_use]
pub fn installed_memory() -> Option<u64> {
    let sys = sysinfo::System::new_with_specifics(
        sysinfo::RefreshKind::nothing()
            .with_memory(sysinfo::MemoryRefreshKind::nothing().with_ram()),
    )
    .ok()?;
    Some(sys.total_memory()).filter(|b| *b > 0)
}

/// The size of a blob that has a raster, before one of its group has been seen: two rasters
/// with not a byte saved by the compression.
const RASTER_PRIOR_BYTES: usize = 2 * sc_tiles::RASTER_BYTES;

/// The size of a blob without a raster, before one of its group has been seen.
const VECTOR_PRIOR_BYTES: usize = 32 << 10;

/// What the cache counts for an entry besides its bytes: the key, the map and the age queue.
const ENTRY_BYTES: usize = 64;

/// Mean of a sum and a count; `None` for no blob.
fn mean(s: Option<&(usize, usize)>) -> Option<usize> {
    s.filter(|s| s.1 > 0).map(|s| s.0 / s.1)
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

/// Whether `group` is built on request by the server (a name on the tile route), not a group of
/// the archive.
#[must_use]
pub fn is_lazy(group: u16) -> bool {
    matches!(group, CTREE_GROUP | DRC_GROUP | DRC_BIN_GROUP | HIER_GROUP)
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
    tile_pick_bytes(&l.tile) + l.raster_layers.len() * 8 + ct + drc + hier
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
    /// The blobs of the last plan: the cache never evicts them.
    keep: HashSet<Key>,
    /// The blobs that are decoded: they hold pick data and are on the GPU (or on their way to
    /// it). Always part of `keep`, as of the last plan.
    decoded: HashSet<Key>,
    /// The tiles the last plan needed (nearest to the centre first).
    last_needed: Vec<TileId>,
    /// Bytes and number of the blobs that arrived (decoded or empty), per group and level.
    seen_level: HashMap<(u16, u8), (usize, usize)>,
    /// The same per group and kind of blob: has a raster or not (an empty tile counts as none).
    seen_kind: HashMap<(u16, bool), (usize, usize)>,
    /// The same per group.
    seen_group: HashMap<u16, (usize, usize)>,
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
            decoded: HashSet::new(),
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
    }

    /// Tells the GPU to free `k`. An upload of it that has not been handed out yet is dropped,
    /// so the pending list of a pyramid that is not drawn stays within its kept set.
    fn gpu_evict(&mut self, k: Key) {
        self.decoded.remove(&k);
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
                self.seen(id, ENTRY_BYTES, None);
            }
            self.put(id, Entry::Empty);
            return;
        };
        if first {
            let charge = ENTRY_BYTES + f.bytes.len() + pick_bytes(&f.loaded);
            self.seen(id, charge, Some(!f.rasters.is_empty()));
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
    fn seen(&mut self, id: Key, charge: usize, raster: Option<bool>) {
        let add = |s: &mut (usize, usize)| {
            s.0 += charge;
            s.1 += 1;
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

    /// Forgets every decoded blob without telling the GPU (it is cleared): the next plan asks for
    /// the decodes again.
    fn forget_decoded(&mut self) {
        for id in std::mem::take(&mut self.decoded) {
            self.cache.update(&id, |e| {
                if let Entry::Blob { pick, .. } = e {
                    *pick = None;
                }
                e.size()
            });
        }
        self.pending.retain(|op| !matches!(op, GpuOp::Upload(_)));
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
        let mut visible: HashSet<TileId> = tiles.iter().copied().collect();
        visible.insert(root);
        self.fetcher.retain_visible(&visible);

        let mut draws = Vec::new();
        // The requests of the frame go to the queue together, so that a worker takes the groups
        // of a tile in one message.
        let mut asks: Vec<(u64, Key)> = Vec::new();
        // The decodes of blobs whose bytes are cached: no request to the source.
        let mut decodes: Vec<(u64, Key, Arc<[u8]>)> = Vec::new();
        let (mut no_hole, mut sharp) = (true, true);
        for (group, (rank, t)) in groups
            .iter()
            .flat_map(|g| tiles.iter().enumerate().map(move |x| (*g, x)))
        {
            let fb = fallback(*t, &|id| self.slot((group, id)));
            let source = match fb {
                Fallback::Own => Some(*t),
                Fallback::Ancestor(a) => Some(a),
                Fallback::Nothing | Fallback::Hole => None,
            };
            if fb != Fallback::Own && fb != Fallback::Nothing {
                sharp = false;
            }
            let mut ask = |prio: u64, key: Key, this: &Self| {
                if this.fetcher.pending(key) || this.backing_off(key, now) {
                    return;
                }
                match this.slot(key) {
                    Slot::Missing => asks.push((prio, key)),
                    Slot::Cached => {
                        if let Some(b) = this.cached_bytes(key) {
                            decodes.push((prio, key, b));
                        }
                    }
                    Slot::Empty | Slot::Loaded => {}
                }
            };
            if fb == Fallback::Hole {
                no_hole = false;
                ask(0, (group, root), self);
            }
            if fb != Fallback::Own && fb != Fallback::Nothing {
                ask(1 + rank as u64, (group, *t), self);
            }
            let Some(src) = source else { continue };
            let sb = src.bounds(&world);
            let ab = t.bounds(&world);
            let clip = clip_px(ab, cam.center, pxd, view_px);
            if clip[2] <= clip[0] || clip[3] <= clip[1] {
                continue;
            }
            draws.push(Draw {
                group,
                source: src,
                area: *t,
                clip,
                offset: split_offset(sb, cam.center).0,
                offset_lo: split_offset(sb, cam.center).1,
                tile_size: (sb[2] - sb[0]) as f32,
            });
            let _ = self.cache.get(&(group, src));
        }
        // The placement group is drawn under the technology layers, which go bottom to top;
        // within a group the coarse sources come first, so a finer tile drawn later never sits
        // under a coarser one.
        draws.sort_by_key(|d| (group_rank(d.group), d.source.z));
        // What this frame uses stays in the cache until a later plan says otherwise.
        let mut keep: HashSet<Key> = draws.iter().map(|d| (d.group, d.source)).collect();
        for g in groups {
            keep.insert((*g, root));
            keep.extend(tiles.iter().map(|t| (*g, *t)));
        }
        self.keep = keep;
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
        for (prio, key, bytes) in &decodes {
            self.fetcher.request_decode(*prio, *key, bytes);
        }
        self.requested += self.fetcher.request_all(&asks) as u64;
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

    /// The size to plan for one blob of `group` at level `z`: the mean of the blobs seen there,
    /// else of the blobs of the group of the same kind (the archive tells the size of the
    /// features of a group, and a level is a raster where they would be under two pixels), else
    /// a prior. A group the archive gives no size for takes the mean of all its blobs seen.
    fn blob_estimate(&self, world: &World, group: u16, z: u8) -> usize {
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
                    RASTER_PRIOR_BYTES
                } else {
                    VECTOR_PRIOR_BYTES
                })
            }
            None => mean(self.seen_group.get(&group)).unwrap_or(RASTER_PRIOR_BYTES),
        }
    }

    /// Bytes of the kept blobs of the last plan that are in the cache.
    fn kept_bytes(&self) -> usize {
        self.keep
            .iter()
            .filter_map(|k| self.cache.bytes_of(k))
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
        let cost = |z: u8| -> usize {
            let per_tile: usize = groups
                .iter()
                .map(|g| self.blob_estimate(world, *g, z))
                .fold(0, usize::saturating_add);
            tiles_at(z).saturating_mul(per_tile)
        };
        let prev = self.cut.filter(|c| c.natural == natural);
        let mut max = prev.map_or(natural, |c| c.max);
        let mut level = prev.map_or(natural, |c| c.level);
        if let Some(c) = prev
            && c.level > 0
            && self.kept_bytes() > cap / 2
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

    /// The decoded blobs of `group` on screen at level `z`, without marking them used (the
    /// legend of the bins reads the counts of the loaded tiles of a level). Only the blobs of the
    /// kept set are decoded, so it walks the decoded set, not the cache.
    #[must_use]
    pub fn loaded_at(&self, group: u16, z: u8) -> Vec<Arc<Loaded>> {
        let mut keys: Vec<Key> = self
            .active
            .decoded
            .iter()
            .filter(|k| k.0 == group && k.1.z == z)
            .copied()
            .collect();
        keys.sort_unstable_by_key(|k| (k.1.x, k.1.y));
        keys.iter()
            .filter_map(|k| match self.active.cache.peek(k) {
                Some(Entry::Blob { pick: Some(l), .. }) => Some(Arc::clone(l)),
                _ => None,
            })
            .collect()
    }

    /// The bytes the tile cache on screen really holds for group `group`.
    #[must_use]
    pub fn group_cache_bytes(&self, group: u16) -> u64 {
        self.active.cache.class_bytes(u64::from(group)) as u64
    }

    /// The tiles of `groups` that the view of the last plan needs, and how many of them the cache
    /// knows (decoded or known empty). The first is `groups.len()` times the tiles of the view.
    #[must_use]
    pub fn view_tiles(&self, groups: &[u16]) -> (usize, usize) {
        let needed = &self.active.last_needed;
        let known = groups
            .iter()
            .map(|g| {
                needed
                    .iter()
                    .filter(|t| self.active.cache.peek(&(*g, **t)).is_some())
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
    /// has applied the list (see [`Residency::apply`]).
    pub fn take_gpu_work(&mut self) -> GpuWork {
        let acked = self.gpu_ack.load(Ordering::SeqCst);
        self.outbox
            .retain(|(_, sent)| sent.is_none_or(|n| n > acked));
        self.outbox
            .extend(self.active.pending.drain(..).map(|op| (op, None)));
        if self.outbox.len() > OUTBOX_MAX {
            // A GPU that does not answer is cleared instead; the decoded blobs are forgotten and
            // the next plan decodes the kept set again from the cached bytes.
            self.outbox.clear();
            self.outbox.push((GpuOp::Clear, None));
            self.active.forget_decoded();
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

#[cfg(test)]
mod render;
#[cfg(test)]
mod tests;
