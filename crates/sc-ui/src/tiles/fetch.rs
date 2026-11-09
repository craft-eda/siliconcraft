//! Tile fetching: a priority queue and a pool of workers over a [`TileSource`]. Workers also
//! decode, so the UI thread only uploads.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

use sc_tiles::{Limits, Tile, TileId, decode};

use super::source::TileSource;

/// A decoded tile.
#[derive(Debug)]
pub struct Loaded {
    /// Where it is.
    pub id: TileId,
    /// The content.
    pub tile: Tile,
}

/// A finished request.
pub struct Done {
    /// The tile.
    pub id: TileId,
    /// `Ok(None)` for an empty tile.
    pub result: Result<Option<Loaded>, String>,
}

/// The requests not yet sent and those in flight.
#[derive(Default)]
pub struct FetchQueue {
    items: Vec<(u64, TileId)>,
    inflight: HashSet<TileId>,
}

impl FetchQueue {
    /// Queues `id` unless it is queued or in flight. Lower `prio` goes first.
    pub fn push(&mut self, prio: u64, id: TileId) -> bool {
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
    pub fn pop(&mut self) -> Option<TileId> {
        let best = (0..self.items.len()).min_by_key(|&i| self.items[i].0)?;
        let (_, id) = self.items.swap_remove(best);
        self.inflight.insert(id);
        Some(id)
    }

    /// Marks a request finished.
    pub fn finish(&mut self, id: TileId) {
        self.inflight.remove(&id);
    }

    /// Drops the requests not yet sent whose tile is not in `visible`.
    pub fn retain_visible(&mut self, visible: &HashSet<TileId>) -> usize {
        let before = self.items.len();
        self.items.retain(|i| visible.contains(&i.1));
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
    pub fn pending(&self, id: TileId) -> bool {
        self.inflight.contains(&id) || self.items.iter().any(|i| i.1 == id)
    }
}

struct Shared {
    queue: Mutex<FetchQueue>,
    cv: Condvar,
    stop: AtomicBool,
    wire: AtomicU64,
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

    /// Queues a request.
    pub fn request(&self, prio: u64, id: TileId) -> bool {
        let added = lock(&self.shared.queue).push(prio, id);
        if added {
            self.shared.cv.notify_one();
        }
        added
    }

    /// Drops queued requests that left the view.
    pub fn retain_visible(&self, visible: &HashSet<TileId>) -> usize {
        lock(&self.shared.queue).retain_visible(visible)
    }

    /// True when `id` is queued or in flight.
    #[must_use]
    pub fn pending(&self, id: TileId) -> bool {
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

/// One tile: a stored copy that does not decode is forgotten and asked for again, once.
fn fetch_one(
    shared: &Shared,
    source: &dyn TileSource,
    cid: &str,
    id: TileId,
) -> Result<Option<Loaded>, String> {
    let mut last = String::new();
    for _ in 0..2 {
        match source.get(cid, id)? {
            None => return Ok(None),
            Some(body) => {
                shared.wire.fetch_add(body.len() as u64, Ordering::Relaxed);
                match decode(&body, &Limits::default()) {
                    Ok(tile) => return Ok(Some(Loaded { id, tile })),
                    Err(e) => {
                        last = e.to_string();
                        source.forget(cid, id);
                    }
                }
            }
        }
    }
    Err(last)
}

fn worker(
    shared: &Shared,
    tx: &Sender<Done>,
    source: &dyn TileSource,
    cid: &str,
    repaint: &(dyn Fn() + Send + Sync),
) {
    loop {
        let id = {
            let mut q = lock(&shared.queue);
            loop {
                if shared.stop.load(Ordering::Relaxed) {
                    return;
                }
                if let Some(id) = q.pop() {
                    break id;
                }
                q = shared
                    .cv
                    .wait(q)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
            }
        };
        let result = fetch_one(shared, source, cid, id);
        lock(&shared.queue).finish(id);
        if tx.send(Done { id, result }).is_err() {
            return;
        }
        repaint();
    }
}
