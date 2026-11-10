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
pub use fetch::{Fetcher, Key, Loaded};
pub use residency::{GpuOp, GpuWork, Residency};
pub use sc_tiles::route::ClientMeta;
use sc_tiles::{Feature, Kind, Tile, TileId, World, cover};
pub use source::{CachedSource, DiskCache, HttpSource, TileSource, valid_cid};

/// Default byte cap of decoded and uploaded data.
pub const CACHE_BYTES: usize = 512 << 20;

/// What the cache knows about a tile.
#[derive(Clone)]
pub enum Entry {
    /// The server has no tile here: everything below is empty too.
    Empty,
    /// A decoded tile.
    Loaded(Arc<Loaded>),
}

/// The state of a tile for the fallback walk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    /// Not fetched.
    Missing,
    /// Known empty.
    Empty,
    /// Decoded.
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

/// Picks what to draw for `id`: itself, else the nearest loaded ancestor.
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
            Slot::Missing => {}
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
    /// Physical pixels per DBU.
    #[allow(dead_code, reason = "read by the tests")]
    pub px_per_dbu: f64,
}

/// The paint order of a group: the placement layers first, then the technology layers from the
/// bottom.
#[must_use]
pub fn group_rank(group: u16) -> u32 {
    if group == sc_tiles::PLACEMENT {
        0
    } else {
        1 + u32::from(group)
    }
}

/// A tile of the offscreen cache accounting: bytes of decoded data plus the same again on the GPU.
#[must_use]
pub fn loaded_bytes(t: &Tile) -> usize {
    let vectors: usize = t
        .vectors
        .iter()
        .map(|v| v.1.len() * std::mem::size_of::<Feature>())
        .sum();
    let rasters = t.rasters.len() * sc_tiles::RASTER_LEN;
    let labels: usize = t.labels.iter().map(|l| l.1.len() + 32).sum();
    2 * (vectors + rasters + labels) + 256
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
const RETRY_AFTER: f64 = 2.0;

/// Operations kept for a GPU that does not acknowledge before the core sends a full state.
const OUTBOX_MAX: usize = 4096;

/// One pyramid, one content id: its cache, its fetchers and what the GPU has still to do.
pub struct Pyramid {
    /// The pyramid.
    pub meta: ClientMeta,
    cache: ByteLru<Key, Entry>,
    /// The fetch pool.
    pub fetcher: Fetcher,
    failed: HashMap<Key, f64>,
    /// What the GPU still has to be told, in order: uploads of decoded tiles and the frees of
    /// tiles dropped from the cache.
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
            cache: ByteLru::new(cap),
            fetcher,
            failed: HashMap::new(),
            pending: Vec::new(),
            requested: 0,
            errors: 0,
            last_error: None,
        }
    }

    fn put(&mut self, id: Key, entry: Entry, upload: bool) {
        let (entry_bytes, new) = match &entry {
            Entry::Empty => (64, None),
            Entry::Loaded(l) => (loaded_bytes(&l.tile), upload.then(|| Arc::clone(l))),
        };
        let ev = self.cache.insert(id, entry, entry_bytes);
        self.pending.extend(ev.into_iter().map(GpuOp::Evict));
        if let Some(l) = new {
            self.pending.push(GpuOp::Upload(l));
        }
    }

    /// Takes finished fetches into the cache. Returns how many arrived.
    fn poll(&mut self, now: f64) -> usize {
        let done = self.fetcher.poll();
        let n = done.len();
        for d in done {
            match d.result {
                Ok(None) => self.put(d.key, Entry::Empty, false),
                Ok(Some(l)) => {
                    self.failed.remove(&d.key);
                    self.put(d.key, Entry::Loaded(Arc::new(l)), true);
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
            Some(Entry::Loaded(_)) => Slot::Loaded,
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
            .filter(|g| *g == sc_tiles::PLACEMENT || self.meta.groups.contains(g))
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
        let (z, mut tiles) = cover(&world, view, pxd);
        let ts = world.tile_side(z) as f64;
        let dist = |t: &TileId| {
            let b = t.bounds(&world);
            let dx = b[0] as f64 + ts / 2.0 - cam.center[0];
            let dy = b[1] as f64 + ts / 2.0 - cam.center[1];
            dx * dx + dy * dy
        };
        tiles.sort_by(|a, b| dist(a).total_cmp(&dist(b)));
        let root = TileId { z: 0, x: 0, y: 0 };
        let mut visible: HashSet<TileId> = tiles.iter().copied().collect();
        visible.insert(root);
        self.fetcher.retain_visible(&visible);

        let mut draws = Vec::new();
        // The requests of the frame go to the queue together, so that a worker takes the groups
        // of a tile in one message.
        let mut asks: Vec<(u64, Key)> = Vec::new();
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
            if fb == Fallback::Hole {
                no_hole = false;
                if !self.fetcher.pending((group, root))
                    && self.slot((group, root)) == Slot::Missing
                    && !self.backing_off((group, root), now)
                {
                    asks.push((0, (group, root)));
                }
            }
            if fb != Fallback::Own
                && fb != Fallback::Nothing
                && !self.fetcher.pending((group, *t))
                && !self.backing_off((group, *t), now)
            {
                asks.push((1 + rank as u64, (group, *t)));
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
        self.requested += self.fetcher.request_all(&asks) as u64;
        Plan {
            z,
            needed: tiles,
            draws,
            no_hole,
            sharp,
            px_per_dbu: pxd,
        }
    }

    fn loaded_all(&self) -> Vec<Arc<Loaded>> {
        self.cache
            .keys()
            .filter_map(|id| match self.cache.peek(id) {
                Some(Entry::Loaded(l)) => Some(Arc::clone(l)),
                _ => None,
            })
            .collect()
    }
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

    /// Starts to fetch the pyramid `meta` in the background. `changed` lists the tiles whose
    /// bytes differ from the pyramid on screen (`None`: any may differ); the others are taken
    /// from it without a request.
    pub fn begin_switch(&mut self, meta: ClientMeta, changed: Option<&[TileId]>) {
        if meta.cid == self.active.meta.cid || self.staging_cid() == Some(meta.cid.as_str()) {
            return;
        }
        let same_grid = meta.world == self.active.meta.world;
        let fetcher = Fetcher::new(&self.source, &meta.cid, self.workers, &self.repaint);
        let mut staging = Pyramid::new(meta, fetcher, self.cap);
        if let (true, Some(changed)) = (same_grid, changed) {
            let changed: HashSet<TileId> = changed.iter().copied().collect();
            let keep: Vec<(Key, Entry)> = self
                .active
                .cache
                .keys()
                .filter(|key| !changed.contains(&key.1))
                .filter_map(|key| self.active.cache.peek(key).map(|e| (*key, e.clone())))
                .collect();
            for (id, entry) in keep {
                staging.put(id, entry, false);
            }
        }
        self.staging = Some(staging);
    }

    /// Takes finished fetches into the caches. Returns how many arrived.
    pub fn poll(&mut self, now: f64) -> usize {
        let n = self.active.poll(now);
        n + self.staging.as_mut().map_or(0, |s| s.poll(now))
    }

    /// Puts a decoded tile or an empty marker straight into the cache on screen (tests).
    #[cfg(test)]
    pub fn insert(&mut self, id: TileId, tile: Option<Tile>) {
        self.insert_in(sc_tiles::PLACEMENT, id, tile);
    }

    /// [`Core::insert`] for a group.
    #[cfg(test)]
    pub fn insert_in(&mut self, group: u16, id: TileId, tile: Option<Tile>) {
        match tile {
            None => self.active.put((group, id), Entry::Empty, false),
            Some(tile) => {
                let l = Arc::new(Loaded { group, id, tile });
                self.active.put((group, id), Entry::Loaded(l), true);
            }
        }
    }

    /// The decoded blob of a group on screen, marking it used.
    pub fn loaded(&mut self, group: u16, id: TileId) -> Option<Arc<Loaded>> {
        match self.active.cache.get(&(group, id)) {
            Some(Entry::Loaded(l)) => Some(Arc::clone(l)),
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
                // The GPU drops everything and takes the new pyramid in one list.
                self.outbox.clear();
                self.gpu_cid = Arc::from(self.active.meta.cid.as_str());
                self.active.pending = std::iter::once(GpuOp::Clear)
                    .chain(self.active.loaded_all().into_iter().map(GpuOp::Upload))
                    .collect();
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
            // A GPU that does not answer is told everything at once instead.
            self.outbox.clear();
            self.outbox.push((GpuOp::Clear, None));
            self.outbox.extend(
                self.active
                    .loaded_all()
                    .into_iter()
                    .map(|l| (GpuOp::Upload(l), None)),
            );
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

/// The two wiring classes: regular wiring and special wiring, with their vias.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Classes {
    /// Regular wiring is drawn and picked.
    pub signal: bool,
    /// Special wiring is drawn and picked.
    pub power: bool,
    /// The obstructions of the layers are drawn; off by default.
    pub obstructions: bool,
}

impl Default for Classes {
    fn default() -> Self {
        Self {
            signal: true,
            power: true,
            obstructions: false,
        }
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
            && switch_slot(kind).is_some_and(|s| self.mask[s])
            && (group == sc_tiles::PLACEMENT
                || (self.tech_on.contains(&group) && !self.tech_off.contains(&(group, regular))))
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
mod tests;
