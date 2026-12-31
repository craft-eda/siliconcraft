//! Tile fetching: a priority queue and a pool of workers over a [`TileSource`]. Workers also
//! decode, so the UI thread only uploads. A request is for one blob: a group of a tile. A blob
//! whose compressed bytes the cache holds is asked for with its bytes ([`Fetcher::request_decode`])
//! and is decoded without a request to the source.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

use sc_tiles::{Layer, Limits, Raster, Tile, TileId, decode};

use super::source::TileSource;

/// A blob of a tile: its group (`sc_tiles::PLACEMENT` or a technology layer) and its tile.
pub type Key = (u16, TileId);

/// What the window reads of a decoded blob besides the GPU (labels, picking, snapping, the
/// legends): everything but the samples of its rasters, which go to the GPU only.
#[derive(Debug)]
pub struct Loaded {
    /// The group.
    pub group: u16,
    /// Where it is.
    pub id: TileId,
    /// The content of a layout group without its rasters (`rasters` is empty); empty for a group
    /// built on request.
    pub tile: Tile,
    /// The layers that are a raster in this blob.
    pub raster_layers: Vec<Layer>,
    /// The content of the clock tree group ([`super::CTREE_GROUP`]).
    pub ctree: Option<sc_tiles::ctree::CtreeTile>,
    /// The content of a rule check group ([`super::DRC_GROUP`], [`super::DRC_BIN_GROUP`]).
    pub drc: Option<sc_tiles::drc::DrcTile>,
    /// The content of the hierarchy group ([`super::HIER_GROUP`]).
    pub hier: Option<sc_tiles::hier::HierTile>,
    /// The content of the route map group ([`super::ROUTE_GROUP`]).
    pub route: Option<sc_tiles::heat::HeatTile>,
}

/// A blob that arrived: its compressed bytes as received and what one decode of them gave.
#[derive(Debug)]
pub struct Fetched {
    /// The compressed bytes.
    pub bytes: Arc<[u8]>,
    /// What the window reads.
    pub loaded: Loaded,
    /// The rasters, for the upload only.
    pub rasters: Vec<(Layer, Raster)>,
}

/// The compressed bytes of a queued decode and the name of its group when it was queued.
type LocalBytes = (Arc<[u8]>, Option<String>);

/// A result of a batch: the blob, what it gave and the name of its group it is for.
type Outcome = (Key, Result<Option<Fetched>, String>, Option<String>);

/// A finished request.
pub struct Done {
    /// The blob.
    pub key: Key,
    /// `Ok(None)` for an empty tile.
    pub result: Result<Option<Fetched>, String>,
    /// The name a group built on request was asked for under (none for a layout blob): a result
    /// of another name than the core's now is dropped, not cached.
    pub name: Option<String>,
}

/// The requests not yet sent and those in flight.
#[derive(Default)]
pub struct FetchQueue {
    items: Vec<(u64, Key)>,
    inflight: HashSet<Key>,
    /// The priority a key had when it was taken, for [`FetchQueue::park`].
    taken: HashMap<Key, u64>,
    /// Keys that wait for a file of the snapshot; they count as in flight.
    parked: Vec<(u64, Key)>,
}

impl FetchQueue {
    /// Queues `id` unless it is queued or in flight. Lower `prio` goes first.
    pub fn push(&mut self, prio: u64, id: Key) -> bool {
        if self.inflight.contains(&id) {
            return false;
        }
        if let Some(item) = self.items.iter_mut().find(|i| i.1 == id) {
            item.0 = item.0.min(prio);
            return false;
        }
        self.items.push((prio, id));
        true
    }

    /// Takes the most urgent request and marks it in flight.
    pub fn pop(&mut self) -> Option<Key> {
        let best = (0..self.items.len()).min_by_key(|&i| self.items[i].0)?;
        let (prio, id) = self.items.swap_remove(best);
        self.inflight.insert(id);
        self.taken.insert(id, prio);
        Some(id)
    }

    /// Takes the most urgent request and with it the other queued groups of the same tile, all
    /// marked in flight: one message asks for them. Ascending by group.
    pub fn pop_batch(&mut self) -> Option<(TileId, Vec<u16>)> {
        let (group, id) = self.pop()?;
        let mut groups = vec![group];
        let mut i = 0;
        while i < self.items.len() {
            if self.items[i].1.1 == id {
                let (prio, k) = self.items.swap_remove(i);
                self.inflight.insert(k);
                self.taken.insert(k, prio);
                groups.push(k.0);
            } else {
                i += 1;
            }
        }
        groups.sort_unstable();
        Some((id, groups))
    }

    /// Marks a request finished: its result was taken.
    pub fn finish(&mut self, id: Key) {
        self.inflight.remove(&id);
        self.taken.remove(&id);
    }

    /// Sets a taken key aside until [`FetchQueue::unpark_all`]: its file has not arrived. It stays
    /// in flight, so it is not queued twice.
    pub fn park(&mut self, id: Key) {
        let prio = self.taken.remove(&id).unwrap_or(u64::MAX);
        self.parked.push((prio, id));
    }

    /// Puts the parked keys back in the queue with the priority they had.
    pub fn unpark_all(&mut self) {
        for (prio, id) in std::mem::take(&mut self.parked) {
            self.inflight.remove(&id);
            self.items.push((prio, id));
        }
    }

    /// Drops the requests not yet sent whose tile is not in `visible`.
    pub fn retain_visible(&mut self, visible: &HashSet<TileId>) -> usize {
        let before = self.items.len();
        self.items.retain(|i| visible.contains(&i.1.1));
        let kept = std::mem::take(&mut self.parked);
        for (prio, id) in kept {
            if visible.contains(&id.1) {
                self.parked.push((prio, id));
            } else {
                self.inflight.remove(&id);
            }
        }
        before - self.items.len()
    }

    /// Requests waiting.
    #[must_use]
    pub fn queued(&self) -> usize {
        self.items.len()
    }

    /// Requests sent whose result was not taken yet.
    #[must_use]
    pub fn in_flight(&self) -> usize {
        self.inflight.len()
    }

    /// True when `id` is queued or in flight.
    #[must_use]
    pub fn pending(&self, id: Key) -> bool {
        self.inflight.contains(&id) || self.queued_key(id)
    }

    /// True when `id` is queued and not yet sent.
    #[must_use]
    pub fn queued_key(&self, id: Key) -> bool {
        self.items.iter().any(|i| i.1 == id)
    }
}

struct Shared {
    queue: Mutex<FetchQueue>,
    cv: Condvar,
    stop: AtomicBool,
    wire: AtomicU64,
    /// The groups built on request and the name each is asked for now (`ctree-<build>`,
    /// `drc-<scope>-<build>`); a group that is not here is not asked for.
    lazy: Mutex<BTreeMap<u16, String>>,
    /// The compressed bytes of the queued requests that are decoded without the source.
    /// With each, the name its group was asked for under when the decode was queued (none for
    /// a layout group): the result carries that name, so bytes of an older build are dropped.
    local: Mutex<HashMap<Key, LocalBytes>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The fetch pool.
pub struct Fetcher {
    shared: Arc<Shared>,
    rx: Receiver<Done>,
    tx: Sender<Done>,
    /// Set when there are no worker threads (the browser): the fetch runs in [`Fetcher::poll`].
    inline: Option<InlineRun>,
}

/// The blobs of a snapshot that a frame fetches and decodes at most.
const INLINE_BLOBS_PER_FRAME: usize = 8;

/// The state of the fetch of a snapshot, which runs on the frames of the window.
struct InlineRun {
    source: Arc<dyn TileSource>,
    cid: String,
    repaint: Arc<dyn Fn() + Send + Sync>,
    /// The generation of the source when the parked blobs were last put back.
    seen: Mutex<u64>,
}

impl InlineRun {
    /// Takes queued blobs, a few per frame: a blob whose file is not here yet is parked until the
    /// source says a file has arrived.
    fn run(&self, shared: &Shared, tx: &Sender<Done>) {
        {
            let generation = self.source.generation();
            let mut seen = lock(&self.seen);
            if *seen != generation {
                *seen = generation;
                lock(&shared.queue).unpark_all();
            }
        }
        let mut blobs = 0;
        while blobs < INLINE_BLOBS_PER_FRAME {
            let Some((id, groups)) = lock(&shared.queue).pop_batch() else {
                return;
            };
            blobs += groups.len();
            let names = lock(&shared.lazy).clone();
            for (key, result, name) in
                fetch_batch(shared, &*self.source, &self.cid, id, &groups, &names)
            {
                if matches!(&result, Err(e) if e == super::source::PENDING) {
                    lock(&shared.queue).park(key);
                    continue;
                }
                let _ = tx.send(Done { key, result, name });
            }
        }
        // More is queued than a frame takes.
        if lock(&shared.queue).queued() > 0 {
            (self.repaint)();
        }
    }
}

impl Fetcher {
    /// Starts `workers` threads that read `cid` from `source`. With 0 workers requests only
    /// queue (for tests).
    #[must_use]
    pub fn new(
        source: &Arc<dyn TileSource>,
        cid: &str,
        workers: usize,
        repaint: &Arc<dyn Fn() + Send + Sync>,
    ) -> Fetcher {
        let shared = Arc::new(Shared {
            queue: Mutex::new(FetchQueue::default()),
            cv: Condvar::new(),
            stop: AtomicBool::new(false),
            wire: AtomicU64::new(0),
            lazy: Mutex::new(BTreeMap::new()),
            local: Mutex::new(HashMap::new()),
        });
        let (tx, rx) = channel();
        let inline = (workers == 0).then(|| InlineRun {
            source: Arc::clone(source),
            cid: cid.to_owned(),
            repaint: Arc::clone(repaint),
            seen: Mutex::new(source.generation()),
        });
        for n in 0..workers {
            let (shared, tx, source, cid, repaint) = (
                Arc::clone(&shared),
                tx.clone(),
                Arc::clone(source),
                cid.to_owned(),
                Arc::clone(repaint),
            );
            let _ = std::thread::Builder::new()
                .name(format!("tiles-fetch-{n}"))
                .spawn(move || worker(&shared, &tx, &*source, &cid, &*repaint));
        }
        Fetcher {
            shared,
            rx,
            tx,
            inline,
        }
    }

    /// The name a group built on request is asked for now.
    #[must_use]
    pub fn lazy_name(&self, group: u16) -> Option<String> {
        lock(&self.shared.lazy).get(&group).cloned()
    }

    /// Names what a group built on request is asked for under (none: it is not asked for).
    pub fn set_lazy(&self, group: u16, name: Option<String>) {
        let mut l = lock(&self.shared.lazy);
        match name {
            Some(n) => {
                l.insert(group, n);
            }
            None => {
                l.remove(&group);
            }
        }
    }

    /// Queues several requests at once, so that a worker takes the groups of a tile together.
    /// Returns how many were new.
    pub fn request_all(&self, items: &[(u64, Key)]) -> usize {
        let added = {
            let mut q = lock(&self.shared.queue);
            items.iter().filter(|(p, k)| q.push(*p, *k)).count()
        };
        if added > 0 {
            self.shared.cv.notify_all();
        }
        added
    }

    /// Queues the decode of a blob from its compressed bytes `bytes`, with priority `prio`; no
    /// request goes to the source. Returns whether it was new.
    pub fn request_decode(&self, prio: u64, key: Key, bytes: &Arc<[u8]>) -> bool {
        let added = {
            let mut q = lock(&self.shared.queue);
            let added = q.push(prio, key);
            if added {
                let name = lock(&self.shared.lazy).get(&key.0).cloned();
                lock(&self.shared.local).insert(key, (Arc::clone(bytes), name));
            }
            added
        };
        if added {
            self.shared.cv.notify_all();
        }
        added
    }

    /// Drops queued requests that left the view.
    pub fn retain_visible(&self, visible: &HashSet<TileId>) -> usize {
        let mut q = lock(&self.shared.queue);
        let n = q.retain_visible(visible);
        if n > 0 {
            let queued: HashSet<Key> = q.items.iter().map(|i| i.1).collect();
            lock(&self.shared.local).retain(|k, _| queued.contains(k));
        }
        n
    }

    /// Drops the queued requests of `group` and the bytes of its queued decodes (the group has a
    /// new name). A decode in flight carries the name it was queued under and is dropped by the
    /// core.
    pub fn forget_group(&self, group: u16) {
        let mut q = lock(&self.shared.queue);
        q.items.retain(|i| i.1.0 != group);
        for (prio, id) in std::mem::take(&mut q.parked) {
            if id.0 == group {
                q.inflight.remove(&id);
            } else {
                q.parked.push((prio, id));
            }
        }
        lock(&self.shared.local).retain(|k, _| k.0 != group);
    }

    /// True when `id` is queued or in flight.
    #[must_use]
    pub fn pending(&self, id: Key) -> bool {
        lock(&self.shared.queue).pending(id)
    }

    /// (queued, in flight).
    #[must_use]
    pub fn counts(&self) -> (usize, usize) {
        let q = lock(&self.shared.queue);
        (q.queued(), q.in_flight())
    }

    /// Compressed bytes received.
    #[must_use]
    pub fn wire_bytes(&self) -> u64 {
        self.shared.wire.load(Ordering::Relaxed)
    }

    /// Finished requests since the last call.
    pub fn poll(&self) -> Vec<Done> {
        if let Some(inline) = &self.inline {
            inline.run(&self.shared, &self.tx);
        }
        let done: Vec<Done> = self.rx.try_iter().collect();
        if !done.is_empty() {
            // A request ends here and not when its result is sent: in between, a frame would find
            // it neither in flight nor in the cache and ask for it again.
            let mut q = lock(&self.shared.queue);
            for d in &done {
                q.finish(d.key);
            }
        }
        done
    }
}

impl Drop for Fetcher {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        self.shared.cv.notify_all();
    }
}

/// Decodes the compressed bytes of a blob of `group` by the format of the group: the one decode
/// of every blob, from the source or from the cache. The rasters are taken out of the tile for
/// the upload.
pub fn decode_blob(group: u16, id: TileId, bytes: Arc<[u8]>) -> Result<Fetched, String> {
    let limits = Limits::default();
    let empty = || Tile {
        id,
        vectors: Vec::new(),
        rasters: Vec::new(),
        labels: Vec::new(),
    };
    let loaded = |tile, raster_layers, ctree, drc, hier, route| Loaded {
        group,
        id,
        tile,
        raster_layers,
        ctree,
        drc,
        hier,
        route,
    };
    let (loaded, rasters) = if group == super::CTREE_GROUP {
        let t = sc_tiles::ctree::decode(&bytes, &limits).map_err(|e| e.to_string())?;
        (
            loaded(empty(), Vec::new(), Some(t), None, None, None),
            Vec::new(),
        )
    } else if group == super::HIER_GROUP {
        let t = sc_tiles::hier::decode(&bytes, &limits).map_err(|e| e.to_string())?;
        (
            loaded(empty(), Vec::new(), None, None, Some(t), None),
            Vec::new(),
        )
    } else if group == super::ROUTE_GROUP {
        let t = sc_tiles::heat::decode(&bytes, &limits).map_err(|e| e.to_string())?;
        (
            loaded(empty(), Vec::new(), None, None, None, Some(t)),
            Vec::new(),
        )
    } else if group == super::DRC_GROUP || group == super::DRC_BIN_GROUP {
        let t = sc_tiles::drc::decode(&bytes, &limits).map_err(|e| e.to_string())?;
        (
            loaded(empty(), Vec::new(), None, Some(t), None, None),
            Vec::new(),
        )
    } else {
        let mut tile = decode(&bytes, &limits).map_err(|e| e.to_string())?;
        let rasters = std::mem::take(&mut tile.rasters);
        let layers = rasters.iter().map(|r| r.0).collect();
        (loaded(tile, layers, None, None, None, None), rasters)
    };
    Ok(Fetched {
        bytes,
        loaded,
        rasters,
    })
}

/// Decodes one blob of the source; one that does not decode is forgotten and asked for again,
/// once.
fn load(
    shared: &Shared,
    source: &dyn TileSource,
    cid: &str,
    (group, id): Key,
    first: Option<Vec<u8>>,
) -> Result<Option<Fetched>, String> {
    let mut last = String::new();
    let mut body = first;
    for attempt in 0..2 {
        if attempt > 0 {
            body = source.get(cid, group, id)?;
        }
        let Some(bytes) = body.take() else {
            return Ok(None);
        };
        shared.wire.fetch_add(bytes.len() as u64, Ordering::Relaxed);
        match decode_blob(group, id, bytes.into()) {
            Ok(f) => return Ok(Some(f)),
            Err(e) => {
                last = e;
                source.forget(cid, group, id);
            }
        }
    }
    Err(last)
}

/// The blob of a group built on request: its name on the same tile route (`ctree-<build>`,
/// `drc-<scope>-<build>`), decoded here by the format of the group. A blob that is for another
/// name than the one asked for by now is an error, so it is not kept.
fn load_lazy(
    shared: &Shared,
    source: &dyn TileSource,
    cid: &str,
    group: u16,
    id: TileId,
) -> Result<Option<Fetched>, String> {
    let Some(name) = lock(&shared.lazy).get(&group).cloned() else {
        return Err("the group is not asked for".to_owned());
    };
    let body = source.get_named(cid, &name, id)?;
    if lock(&shared.lazy).get(&group) != Some(&name) {
        return Err("the name of the group changed".to_owned());
    }
    let Some(bytes) = body else { return Ok(None) };
    shared.wire.fetch_add(bytes.len() as u64, Ordering::Relaxed);
    decode_blob(group, id, bytes.into()).map(Some)
}

/// The blobs of `groups` of a tile, asked for in one message; a group built on request by its own
/// name on the same route.
fn fetch_batch(
    shared: &Shared,
    source: &dyn TileSource,
    cid: &str,
    id: TileId,
    groups: &[u16],
    names: &BTreeMap<u16, String>,
) -> Vec<Outcome> {
    // The blobs whose bytes the cache holds are decoded here, without the source, under the
    // name they were queued with.
    let mut out = Vec::new();
    let mut fetch = Vec::new();
    for g in groups {
        match lock(&shared.local).remove(&(*g, id)) {
            Some((bytes, name)) => out.push(((*g, id), decode_blob(*g, id, bytes).map(Some), name)),
            None => fetch.push(*g),
        }
    }
    let name = |g: u16| names.get(&g).cloned();
    let (lazy, plain): (Vec<u16>, Vec<u16>) = fetch.iter().partition(|g| super::is_lazy(**g));
    if !plain.is_empty() {
        out.extend(
            fetch_plain(shared, source, cid, id, &plain)
                .into_iter()
                .map(|(k, r)| (k, r, name(k.0))),
        );
    }
    for g in lazy {
        out.push(((g, id), load_lazy(shared, source, cid, g, id), name(g)));
    }
    out
}

/// The blobs of the layout `groups` of a tile, asked for in one message.
fn fetch_plain(
    shared: &Shared,
    source: &dyn TileSource,
    cid: &str,
    id: TileId,
    groups: &[u16],
) -> Vec<(Key, Result<Option<Fetched>, String>)> {
    match source.get_many(cid, id, groups) {
        Ok(blobs) if blobs.len() == groups.len() => groups
            .iter()
            .zip(blobs)
            .map(|(g, b)| ((*g, id), load(shared, source, cid, (*g, id), b)))
            .collect(),
        Ok(_) => groups
            .iter()
            .map(|g| {
                (
                    (*g, id),
                    Err("the reply has the wrong number of blobs".to_owned()),
                )
            })
            .collect(),
        Err(e) => groups.iter().map(|g| ((*g, id), Err(e.clone()))).collect(),
    }
}

fn worker(
    shared: &Shared,
    tx: &Sender<Done>,
    source: &dyn TileSource,
    cid: &str,
    repaint: &(dyn Fn() + Send + Sync),
) {
    loop {
        let (id, groups) = {
            let mut q = lock(&shared.queue);
            loop {
                if shared.stop.load(Ordering::Relaxed) {
                    return;
                }
                if let Some(batch) = q.pop_batch() {
                    break batch;
                }
                q = shared
                    .cv
                    .wait(q)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
            }
        };
        let names = lock(&shared.lazy).clone();
        let results = fetch_batch(shared, source, cid, id, &groups, &names);
        for (key, result, name) in results {
            if tx.send(Done { key, result, name }).is_err() {
                return;
            }
        }
        repaint();
    }
}
