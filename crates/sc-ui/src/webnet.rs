//! The transport of a static snapshot: answers by file name, fetched by the browser.
//!
//! The blocking client of the workstation (`client::Api`, `tiles::TileSource`) asks the store for
//! the file of a request. A file that has arrived is returned; a file that has not starts one
//! fetch (once) and the call fails as pending. The driver of the page (`session.rs`,
//! `tiles/fetch.rs`) keeps such a job queued and runs it again when [`Store::generation`] has
//! moved. Every request of a snapshot is a pure read, so a rerun is safe.
//!
//! Memory: an answer is held while the jobs that need it run and is dropped when the job that
//! touched it has finished ([`Store::end_job`]); a tile blob is handed over once ([`Store::take`]).
//! Only the pinned files (metadata and status) stay.
//!
//! The store does no I/O itself: it calls the [`Fetch`] it was made with, which the browser build
//! backs with `fetch` and the tests with a script.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};

use crate::webfiles::Index;

/// Starts the retrieval of the file `name` (a path below the folder of the snapshot) and calls
/// `done` once with its bytes or the reason it failed. It never calls `done` before it returns.
pub type Fetch = Box<dyn Fn(&str, Box<dyn FnOnce(Result<Vec<u8>, String>) + Send>) + Send + Sync>;

/// The text of the failure of a tile read that has to wait for its file.
pub const PENDING: &str = "waiting for the snapshot file";

/// What the store has for a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Lookup {
    /// The bytes of the file.
    Bytes(Arc<[u8]>),
    /// The fetch is on its way (or just started).
    Pending,
    /// The fetch failed; the reason.
    Failed(String),
}

#[derive(Default)]
struct Inner {
    held: BTreeMap<String, Result<Arc<[u8]>, String>>,
    requested: BTreeSet<String>,
    pinned: BTreeSet<String>,
    /// The files the running job has read, to be dropped when it is finished.
    touched: Vec<String>,
}

/// The files of a snapshot that have arrived.
pub struct Store {
    index: Index,
    fetch: Fetch,
    inner: Mutex<Inner>,
    generation: AtomicU64,
    pending_seen: AtomicBool,
    wake: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    me: Weak<Store>,
}

impl std::fmt::Debug for Store {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Store({})", self.index.cid)
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Store {
    /// A store over the snapshot described by `index`, fetching with `fetch`.
    #[must_use]
    pub fn new(index: Index, fetch: Fetch) -> Arc<Store> {
        Arc::new_cyclic(|me| Store {
            index,
            fetch,
            inner: Mutex::new(Inner::default()),
            generation: AtomicU64::new(0),
            pending_seen: AtomicBool::new(false),
            wake: Mutex::new(None),
            me: me.clone(),
        })
    }

    /// The index of the snapshot.
    #[must_use]
    pub fn index(&self) -> &Index {
        &self.index
    }

    /// What `f` is told whenever a file arrives (the repaint of the window).
    pub fn set_wake(&self, f: Arc<dyn Fn() + Send + Sync>) {
        *lock(&self.wake) = Some(f);
    }

    /// Counts the files that have arrived; a parked job runs again when it has moved.
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    /// True when a read since the last call had to wait for its file. The driver clears it
    /// before a job and reads it after, to tell a finished job from one that has to run again.
    pub fn take_pending_seen(&self) -> bool {
        self.pending_seen.swap(false, Ordering::SeqCst)
    }

    /// Keeps `name` in memory for good once it has arrived.
    pub fn pin(&self, name: &str) {
        lock(&self.inner).pinned.insert(name.to_owned());
    }

    /// The arrival of a file.
    pub fn land(&self, name: &str, result: Result<Vec<u8>, String>) {
        {
            let mut i = lock(&self.inner);
            i.requested.remove(name);
            i.held.insert(name.to_owned(), result.map(Into::into));
        }
        self.generation.fetch_add(1, Ordering::SeqCst);
        let wake = lock(&self.wake).clone();
        if let Some(w) = wake {
            w();
        }
    }

    fn start(&self, name: &str) {
        if !lock(&self.inner).requested.insert(name.to_owned()) {
            return;
        }
        let me = self.me.clone();
        let file = name.to_owned();
        (self.fetch)(
            name,
            Box::new(move |r| {
                if let Some(store) = me.upgrade() {
                    store.land(&file, r);
                }
            }),
        );
    }

    /// The file `name`, starting its fetch when it is not here. The file stays until
    /// [`Store::end_job`] unless it is pinned.
    pub fn read(&self, name: &str) -> Lookup {
        let held = {
            let mut i = lock(&self.inner);
            let h = i.held.get(name).cloned();
            if h.is_some() {
                i.touched.push(name.to_owned());
            }
            h
        };
        match held {
            Some(Ok(b)) => Lookup::Bytes(b),
            Some(Err(e)) => Lookup::Failed(e),
            None => {
                self.pending_seen.store(true, Ordering::SeqCst);
                self.start(name);
                Lookup::Pending
            }
        }
    }

    /// True when the file `name` is here. A file that is not starts its fetch and sets the
    /// pending flag; nothing is consumed.
    pub fn has(&self, name: &str) -> bool {
        if lock(&self.inner).held.contains_key(name) {
            return true;
        }
        self.pending_seen.store(true, Ordering::SeqCst);
        self.start(name);
        false
    }

    /// The file `name` handed over: it is not kept (the caller caches what it needs).
    pub fn take(&self, name: &str) -> Lookup {
        let held = lock(&self.inner).held.remove(name);
        match held {
            Some(Ok(b)) => Lookup::Bytes(b),
            Some(Err(e)) => Lookup::Failed(e),
            None => {
                self.pending_seen.store(true, Ordering::SeqCst);
                self.start(name);
                Lookup::Pending
            }
        }
    }

    /// A job ends: when it is `finished`, the files it read are dropped (a job that has to run
    /// again keeps them, so that its next run gets further).
    pub fn end_job(&self, finished: bool) {
        let mut i = lock(&self.inner);
        let touched = std::mem::take(&mut i.touched);
        if finished {
            for n in touched {
                if !i.pinned.contains(&n) {
                    i.held.remove(&n);
                }
            }
        }
    }

    /// How many files are held (for the bound that the tests check).
    #[must_use]
    pub fn held(&self) -> usize {
        lock(&self.inner).held.len()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    type Callback = Box<dyn FnOnce(Result<Vec<u8>, String>) + Send>;
    /// The fetches asked for: the file name and where its bytes go.
    type Asked = Arc<Mutex<Vec<(String, Callback)>>>;

    /// A store whose fetches are completed by the test, and the list of the files asked for.
    fn scripted() -> (Arc<Store>, Asked) {
        let asked: Asked = Arc::default();
        let a = Arc::clone(&asked);
        let fetch: Fetch =
            Box::new(move |name, done| a.lock().unwrap().push((name.to_owned(), done)));
        let cid = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        (Store::new(Index::new(cid, "t"), fetch), asked)
    }

    fn deliver(asked: &Mutex<Vec<(String, Callback)>>, bytes: &[u8]) {
        let (_, done) = asked.lock().unwrap().remove(0);
        done(Ok(bytes.to_vec()));
    }

    #[test]
    fn a_missing_file_starts_one_fetch_and_is_pending() {
        let (s, asked) = scripted();
        assert_eq!(s.read("a/x.json"), Lookup::Pending);
        assert_eq!(s.read("a/x.json"), Lookup::Pending);
        assert_eq!(asked.lock().unwrap().len(), 1, "one fetch for two reads");
        assert!(s.take_pending_seen());
        assert!(!s.take_pending_seen(), "the flag is taken");
    }

    #[test]
    fn an_arrived_file_is_read_and_moves_the_generation() {
        let (s, asked) = scripted();
        let g = s.generation();
        let _ = s.read("a/x.json");
        deliver(&asked, b"{}");
        assert_eq!(s.generation(), g + 1);
        let _ = s.take_pending_seen();
        assert_eq!(s.read("a/x.json"), Lookup::Bytes(Arc::from(&b"{}"[..])));
        assert!(!s.take_pending_seen());
    }

    #[test]
    fn a_failed_fetch_is_a_failure_not_a_retry() {
        let (s, asked) = scripted();
        let _ = s.read("a/x.json");
        let (_, done) = asked.lock().unwrap().remove(0);
        done(Err("status 500".into()));
        assert_eq!(s.read("a/x.json"), Lookup::Failed("status 500".into()));
        assert!(asked.lock().unwrap().is_empty());
    }

    #[test]
    fn the_files_of_a_finished_job_are_dropped_and_pinned_ones_stay() {
        let (s, asked) = scripted();
        s.pin("a/meta.json");
        for n in ["a/meta.json", "a/x.json"] {
            let _ = s.read(n);
            deliver(&asked, b"1");
        }
        assert_eq!(s.held(), 2);
        // A job that read both, and has to run again, keeps them.
        let _ = (s.read("a/meta.json"), s.read("a/x.json"));
        s.end_job(false);
        assert_eq!(s.held(), 2);
        // The rerun finishes: only the pinned file stays.
        let _ = (s.read("a/meta.json"), s.read("a/x.json"));
        s.end_job(true);
        assert_eq!(s.held(), 1);
        assert!(matches!(s.read("a/meta.json"), Lookup::Bytes(_)));
    }

    #[test]
    fn a_taken_file_is_not_kept() {
        let (s, asked) = scripted();
        assert_eq!(s.take("t/p/0/0/0"), Lookup::Pending);
        deliver(&asked, b"tile");
        assert!(matches!(s.take("t/p/0/0/0"), Lookup::Bytes(_)));
        assert_eq!(s.held(), 0);
    }
}
