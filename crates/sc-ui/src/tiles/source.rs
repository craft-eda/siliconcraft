//! Where tile bytes come from: the server over HTTP, a disk cache in front of it, or a script in
//! the tests.

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use sc_tiles::TileId;
use sc_tiles::http::{Conn, Target};

/// A source of compressed tiles.
pub trait TileSource: Send + Sync {
    /// The compressed tile `id` of the pyramid `cid`: `Ok(None)` when the pyramid has no tile
    /// there (empty), an error when the source cannot say.
    ///
    /// # Errors
    /// The reason the source cannot answer, as text.
    fn get(&self, cid: &str, id: TileId) -> Result<Option<Vec<u8>>, String>;

    /// Forgets a stored copy of tile `id` that did not decode, so that the next `get` asks the
    /// origin again. A source that stores nothing has nothing to forget.
    fn forget(&self, _cid: &str, _id: TileId) {}
}

/// True when `cid` is a content id as the server writes it: 64 lowercase hex digits. Anything
/// else is never put in a path or a URL.
#[must_use]
pub fn valid_cid(cid: &str) -> bool {
    cid.len() == 64
        && cid
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The tiles of a server, over keep-alive connections that are reused between calls.
pub struct HttpSource {
    target: Target,
    idle: Mutex<Vec<Conn>>,
}

impl HttpSource {
    /// A source over `target`.
    #[must_use]
    pub fn new(target: Target) -> Self {
        Self {
            target,
            idle: Mutex::new(Vec::new()),
        }
    }

    fn take(&self) -> Option<Conn> {
        self.idle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pop()
    }

    fn give(&self, conn: Conn) {
        let mut idle = self
            .idle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // The pool is as wide as the number of fetch workers; more are just closed.
        if idle.len() < sc_tiles::http::CLIENT_CONNECTIONS {
            idle.push(conn);
        }
    }
}

impl TileSource for HttpSource {
    fn get(&self, cid: &str, id: TileId) -> Result<Option<Vec<u8>>, String> {
        if !valid_cid(cid) {
            return Err("not a content id".into());
        }
        let path = format!("/v1/t/{cid}/{}/{}/{}", id.z, id.x, id.y);
        let mut last = String::from("no connection");
        // A kept connection may have been closed by the server: one retry on a new one.
        for attempt in 0..2 {
            let mut conn = match (attempt, self.take()) {
                (0, Some(c)) => c,
                _ => match Conn::connect(&self.target) {
                    Ok(c) => c,
                    Err(e) => {
                        last = e.to_string();
                        continue;
                    }
                },
            };
            match conn.get(&path) {
                Ok(r) => {
                    let out = match r.status {
                        200 => Ok(Some(r.body)),
                        // The pyramid has no tile there. Only this answer is stored as empty.
                        204 => Ok(None),
                        // Another content id than the server serves: not cached, asked again
                        // after the next status.
                        404 => Err("unknown content id".to_owned()),
                        s => Err(format!("status {s}")),
                    };
                    self.give(conn);
                    return out;
                }
                Err(e) => last = e.to_string(),
            }
        }
        Err(last)
    }
}

/// Compressed tiles on disk, one folder per content id: `<dir>/<cid>/<z>_<x>_<y>`; an empty file
/// means that the pyramid has no tile there.
#[derive(Clone)]
pub struct DiskCache {
    dir: PathBuf,
}

impl DiskCache {
    /// A cache in `dir` (created when the first tile is written).
    #[must_use]
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    /// The file of a tile; `None` for a name that is not a content id.
    fn file(&self, cid: &str, id: TileId) -> Option<PathBuf> {
        valid_cid(cid).then(|| {
            self.dir
                .join(cid)
                .join(format!("{}_{}_{}", id.z, id.x, id.y))
        })
    }

    /// Removes the stored copy of a tile.
    pub fn remove(&self, cid: &str, id: TileId) {
        if let Some(f) = self.file(cid, id) {
            let _ = fs::remove_file(f);
        }
    }

    /// The stored tile: `None` when nothing is stored, `Some(None)` when it is stored that the
    /// pyramid has no tile there.
    #[must_use]
    #[allow(clippy::option_option, reason = "not stored, stored as absent, stored")]
    pub fn read(&self, cid: &str, id: TileId) -> Option<Option<Vec<u8>>> {
        let path = self.file(cid, id)?;
        // A compressed tile is far below this; a larger file is not one of ours.
        if fs::metadata(&path).ok()?.len() > MAX_TILE_FILE {
            return None;
        }
        let bytes = fs::read(path).ok()?;
        Some((!bytes.is_empty()).then_some(bytes))
    }

    /// Stores a tile (best effort: a cache that cannot be written is a cache that misses).
    pub fn write(&self, cid: &str, id: TileId, tile: Option<&[u8]>) {
        let Some(path) = self.file(cid, id) else {
            return;
        };
        let Some(folder) = path.parent() else { return };
        if make_private_dirs(folder).is_err() {
            return;
        }
        // A reader never sees half a tile: write beside it and rename.
        let temp = folder.join(format!(".{}_{}_{}.tmp", id.z, id.x, id.y));
        let ok = fs::File::create(&temp)
            .and_then(|mut f| f.write_all(tile.unwrap_or(&[])))
            .is_ok();
        if !ok || fs::rename(&temp, &path).is_err() {
            let _ = fs::remove_file(&temp);
        }
    }

    /// [`DiskCache::prune`] on a thread of its own.
    pub fn prune_in_background(
        &self,
        keep: &str,
        max_bytes: u64,
    ) -> Option<std::thread::JoinHandle<()>> {
        let (cache, keep) = (self.clone(), keep.to_owned());
        std::thread::Builder::new()
            .name("cache-prune".into())
            .spawn(move || cache.prune(&keep, max_bytes))
            .ok()
    }

    /// Removes the folders of other content ids, oldest first, until the cache is within
    /// `max_bytes`. The folder of `keep` stays.
    pub fn prune(&self, keep: &str, max_bytes: u64) {
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return;
        };
        let mut folders: Vec<(std::time::SystemTime, PathBuf, u64)> = Vec::new();
        let mut total = 0u64;
        for e in entries.flatten() {
            let path = e.path();
            // Only folders named like a content id are the cache's.
            if !path.is_dir()
                || !path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(valid_cid)
            {
                continue;
            }
            let size = folder_size(&path);
            total += size;
            if path.file_name().is_some_and(|n| n == keep) {
                continue;
            }
            let age = e
                .metadata()
                .and_then(|m| m.modified())
                .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
            folders.push((age, path, size));
        }
        folders.sort();
        for (_, path, size) in folders {
            if total <= max_bytes {
                break;
            }
            if fs::remove_dir_all(&path).is_ok() {
                total = total.saturating_sub(size);
            }
        }
    }
}

/// The largest file read back from the cache.
const MAX_TILE_FILE: u64 = 64 << 20;

/// Creates `folder` and its parents; the ones made here are for the user only.
fn make_private_dirs(folder: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt as _;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(folder)
}

fn folder_size(dir: &Path) -> u64 {
    fs::read_dir(dir).map_or(0, |rd| {
        rd.flatten()
            .filter_map(|e| e.metadata().ok())
            .map(|m| m.len())
            .sum()
    })
}

/// A disk cache in front of another source: a stored tile never touches the network.
pub struct CachedSource<S> {
    inner: S,
    disk: DiskCache,
}

impl<S: TileSource> CachedSource<S> {
    /// `inner` behind `disk`.
    #[must_use]
    pub fn new(inner: S, disk: DiskCache) -> Self {
        Self { inner, disk }
    }
}

impl<S: TileSource> TileSource for CachedSource<S> {
    fn get(&self, cid: &str, id: TileId) -> Result<Option<Vec<u8>>, String> {
        if let Some(hit) = self.disk.read(cid, id) {
            return Ok(hit);
        }
        let tile = self.inner.get(cid, id)?;
        self.disk.write(cid, id, tile.as_deref());
        Ok(tile)
    }

    fn forget(&self, cid: &str, id: TileId) {
        self.disk.remove(cid, id);
        self.inner.forget(cid, id);
    }
}
