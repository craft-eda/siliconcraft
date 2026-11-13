//! Tile fetching: a priority queue and a pool of workers over a [`TileSource`]. Workers also
//! decode, so the UI thread only uploads. A request is for one blob: a group of a tile.

use std::collections::{BTreeMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

use sc_tiles::{Limits, Tile, TileId, decode};

use super::source::TileSource;

/// A blob of a tile: its group (`sc_tiles::PLACEMENT` or a technology layer) and its tile.
pub type Key = (u16, TileId);

/// A decoded blob.
#[derive(Debug)]
pub struct Loaded {
    /// The group.
    pub group: u16,
    /// Where it is.
    pub id: TileId,
    /// The content of a layout group; empty for a group built on request.
    pub tile: Tile,
    /// The content of the clock tree group ([`super::CTREE_GROUP`]).
    pub ctree: Option<sc_tiles::ctree::CtreeTile>,
    /// The content of a rule check group ([`super::DRC_GROUP`], [`super::DRC_BIN_GROUP`]).
    pub drc: Option<sc_tiles::drc::DrcTile>,
    /// The content of the hierarchy group ([`super::HIER_GROUP`]).
    pub hier: Option<sc_tiles::hier::HierTile>,
}

/// A finished request.
pub struct Done {
    /// The blob.
    pub key: Key,
    /// `Ok(None)` for an empty tile.
    pub result: Result<Option<Loaded>, String>,
    /// The name a group built on request was asked for under (none for a layout blob): a result
    /// of another name than the core's now is dropped, not cached.
    pub name: Option<String>,
}

/// The requests not yet sent and those in flight.
#[derive(Default)]
pub struct FetchQueue {
    items: Vec<(u64, Key)>,
    inflight: HashSet<Key>,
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
        let (_, id) = self.items.swap_remove(best);
        self.inflight.insert(id);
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
                let (_, k) = self.items.swap_remove(i);
                self.inflight.insert(k);
                groups.push(k.0);
            } else {
                i += 1;
            }
        }
        groups.sort_unstable();
        Some((id, groups))
    }

    /// Marks a request finished.
    pub fn finish(&mut self, id: Key) {
        self.inflight.remove(&id);
    }

    /// Drops the requests not yet sent whose tile is not in `visible`.
    pub fn retain_visible(&mut self, visible: &HashSet<TileId>) -> usize {
        let before = self.items.len();
        self.items.retain(|i| visible.contains(&i.1.1));
        before - self.items.len()
    }

    /// Requests waiting.
    #[must_use]
    pub fn queued(&self) -> usize {
        self.items.len()
    }

    /// Requests sent and not finished.
    #[must_use]
    pub fn in_flight(&self) -> usize {
        self.inflight.len()
    }

    /// True when `id` is queued or in flight.
    #[must_use]
    pub fn pending(&self, id: Key) -> bool {
        self.inflight.contains(&id) || self.items.iter().any(|i| i.1 == id)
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
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The fetch pool.
pub struct Fetcher {
    shared: Arc<Shared>,
    rx: Receiver<Done>,
    _tx: Sender<Done>,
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
        });
        let (tx, rx) = channel();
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
            _tx: tx,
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

    /// Drops queued requests that left the view.
    pub fn retain_visible(&self, visible: &HashSet<TileId>) -> usize {
        lock(&self.shared.queue).retain_visible(visible)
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
        self.rx.try_iter().collect()
    }
}

impl Drop for Fetcher {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        self.shared.cv.notify_all();
    }
}

/// Decodes one blob; one that does not decode is forgotten and asked for again, once.
fn load(
    shared: &Shared,
    source: &dyn TileSource,
    cid: &str,
    (group, id): Key,
    first: Option<Vec<u8>>,
) -> Result<Option<Loaded>, String> {
    let mut last = String::new();
    let mut body = first;
    for attempt in 0..2 {
        if attempt > 0 {
            body = source.get(cid, group, id)?;
        }
        let Some(bytes) = &body else { return Ok(None) };
        shared.wire.fetch_add(bytes.len() as u64, Ordering::Relaxed);
        match decode(bytes, &Limits::default()) {
            Ok(tile) => {
                return Ok(Some(Loaded {
                    group,
                    id,
                    tile,
                    ctree: None,
                    drc: None,
                    hier: None,
                }));
            }
            Err(e) => {
                last = e.to_string();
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
) -> Result<Option<Loaded>, String> {
    let Some(name) = lock(&shared.lazy).get(&group).cloned() else {
        return Err("the group is not asked for".to_owned());
    };
    let body = source.get_named(cid, &name, id)?;
    if lock(&shared.lazy).get(&group) != Some(&name) {
        return Err("the name of the group changed".to_owned());
    }
    let Some(bytes) = body else { return Ok(None) };
    shared.wire.fetch_add(bytes.len() as u64, Ordering::Relaxed);
    let empty = Tile {
        id,
        vectors: Vec::new(),
        rasters: Vec::new(),
        labels: Vec::new(),
    };
    let (ctree, drc, hier) = if group == super::CTREE_GROUP {
        let t = sc_tiles::ctree::decode(&bytes, &Limits::default()).map_err(|e| e.to_string())?;
        (Some(t), None, None)
    } else if group == super::HIER_GROUP {
        let t = sc_tiles::hier::decode(&bytes, &Limits::default()).map_err(|e| e.to_string())?;
        (None, None, Some(t))
    } else {
        let t = sc_tiles::drc::decode(&bytes, &Limits::default()).map_err(|e| e.to_string())?;
        (None, Some(t), None)
    };
    Ok(Some(Loaded {
        group,
        id,
        tile: empty,
        ctree,
        drc,
        hier,
    }))
}

/// The blobs of `groups` of a tile, asked for in one message; a group built on request by its own
/// name on the same route.
fn fetch_batch(
    shared: &Shared,
    source: &dyn TileSource,
    cid: &str,
    id: TileId,
    groups: &[u16],
) -> Vec<(Key, Result<Option<Loaded>, String>)> {
    let (lazy, plain): (Vec<u16>, Vec<u16>) = groups.iter().partition(|g| super::is_lazy(**g));
    let mut out = if plain.is_empty() {
        Vec::new()
    } else {
        fetch_plain(shared, source, cid, id, &plain)
    };
    for g in lazy {
        out.push(((g, id), load_lazy(shared, source, cid, g, id)));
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
) -> Vec<(Key, Result<Option<Loaded>, String>)> {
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
        let results = fetch_batch(shared, source, cid, id, &groups);
        for (key, result) in results {
            lock(&shared.queue).finish(key);
            let name = names.get(&key.0).cloned();
            if tx.send(Done { key, result, name }).is_err() {
                return;
            }
        }
        repaint();
    }
}
