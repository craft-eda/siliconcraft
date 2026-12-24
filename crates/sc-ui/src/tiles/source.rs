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
    /// The compressed blob of `group` of tile `id` of the pyramid `cid`: `Ok(None)` when the
    /// pyramid has none there (empty), an error when the source cannot say.
    ///
    /// # Errors
    /// The reason the source cannot answer, as text.
    fn get(&self, cid: &str, group: u16, id: TileId) -> Result<Option<Vec<u8>>, String>;

    /// The compressed blobs of `groups` (ascending, unique) of tile `id`, in that order. A source
    /// that can ask for them in one message does; the default asks one by one.
    ///
    /// # Errors
    /// The reason the source cannot answer, as text.
    fn get_many(
        &self,
        cid: &str,
        id: TileId,
        groups: &[u16],
    ) -> Result<Vec<Option<Vec<u8>>>, String> {
        groups.iter().map(|g| self.get(cid, *g, id)).collect()
    }

    /// The compressed blob of the group `group` of tile `id`, for a group that is named by a text
    /// and built on request (`ctree-<build>`): the same route as the layout groups, so its cache
    /// headers and limits are theirs. `Ok(None)` for an empty tile.
    ///
    /// # Errors
    /// The reason the source cannot answer, as text; a source that has no such groups says so.
    fn get_named(&self, _cid: &str, _group: &str, _id: TileId) -> Result<Option<Vec<u8>>, String> {
        Err("this source has no groups built on request".to_owned())
    }

    /// Counts the files that have arrived, for a source that waits for them ([`PENDING`]); a blob
    /// that waited is asked for again when it has moved.
    fn generation(&self) -> u64 {
        0
    }

    /// Forgets a stored copy of a blob that did not decode, so that the next `get` asks the
    /// origin again. A source that stores nothing has nothing to forget.
    fn forget(&self, _cid: &str, _group: u16, _id: TileId) {}
}

/// The failure of a read that has to wait for its file (a source of a snapshot): the blob is
/// asked for again later, not marked as failed.
pub const PENDING: &str = crate::webnet::PENDING;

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

impl HttpSource {
    /// `GET path` on a kept connection, with one retry on a new one; the status and the body.
    fn fetch(&self, path: &str) -> Result<(u16, Vec<u8>), String> {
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
            match conn.get(path) {
                Ok(r) => {
                    self.give(conn);
                    return Ok((r.status, r.body));
                }
                Err(e) => last = e.to_string(),
            }
        }
        Err(last)
    }
}

impl TileSource for HttpSource {
    fn get(&self, cid: &str, group: u16, id: TileId) -> Result<Option<Vec<u8>>, String> {
        if !valid_cid(cid) {
            return Err("not a content id".into());
        }
        let path = format!(
            "/v1/t/{cid}/{}/{}/{}/{}",
            sc_tiles::group_name(group),
            id.z,
            id.x,
            id.y
        );
        match self.fetch(&path)? {
            (200, body) => Ok(Some(body)),
            // The pyramid has no tile there. Only this answer is stored as empty.
            (204, _) => Ok(None),
            // Another content id than the server serves: not cached, asked again after the
            // next status.
            (404, _) => Err("unknown content id".to_owned()),
            (s, _) => Err(format!("status {s}")),
        }
    }

    fn get_named(&self, cid: &str, group: &str, id: TileId) -> Result<Option<Vec<u8>>, String> {
        if !valid_cid(cid) {
            return Err("not a content id".into());
        }
        if group.is_empty()
            || !group
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return Err("not a group name".into());
        }
        let path = format!("/v1/t/{cid}/{group}/{}/{}/{}", id.z, id.x, id.y);
        match self.fetch(&path)? {
            (200, body) => Ok(Some(body)),
            (204, _) => Ok(None),
            // The build of the timer is gone or another content id is served: not stored.
            (404, _) => Err("unknown group or content id".to_owned()),
            (s, _) => Err(format!("status {s}")),
        }
    }

    fn get_many(
        &self,
        cid: &str,
        id: TileId,
        groups: &[u16],
    ) -> Result<Vec<Option<Vec<u8>>>, String> {
        let [one] = groups else {
            if !valid_cid(cid) {
                return Err("not a content id".into());
            }
            if groups.is_empty() {
                return Ok(Vec::new());
            }
            let path = format!(
                "/v1/t/{cid}/{}/{}/{}?g={}",
                id.z,
                id.x,
                id.y,
                sc_tiles::frames::groups_list(groups)
            );
            return match self.fetch(&path)? {
                (200, body) => sc_tiles::frames::decode_frames(&body, groups)
                    .map(|v| v.into_iter().map(|b| b.map(<[u8]>::to_vec)).collect()),
                (404, _) => Err("unknown content id".to_owned()),
                (s, _) => Err(format!("status {s}")),
            };
        };
        // One group is the plain route: a reply that browsers and proxies cache by itself.
        Ok(vec![self.get(cid, *one, id)?])
    }
}

/// Compressed blobs on disk, one folder per content id: `<dir>/<cid>/<group>_<z>_<x>_<y>`; an
/// empty file means that the pyramid has no blob there.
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
    fn file(&self, cid: &str, group: u16, id: TileId) -> Option<PathBuf> {
        valid_cid(cid).then(|| {
            self.dir.join(cid).join(format!(
                "{}_{}_{}_{}",
                sc_tiles::group_name(group),
                id.z,
                id.x,
                id.y
            ))
        })
    }

    /// Removes the stored copy of a tile.
    pub fn remove(&self, cid: &str, group: u16, id: TileId) {
        if let Some(f) = self.file(cid, group, id) {
            let _ = fs::remove_file(f);
        }
    }

    /// The stored tile: `None` when nothing is stored, `Some(None)` when it is stored that the
    /// pyramid has no tile there.
    #[must_use]
    #[allow(clippy::option_option, reason = "not stored, stored as absent, stored")]
    pub fn read(&self, cid: &str, group: u16, id: TileId) -> Option<Option<Vec<u8>>> {
        let path = self.file(cid, group, id)?;
        // A compressed tile is far below this; a larger file is not one of ours.
        if fs::metadata(&path).ok()?.len() > MAX_TILE_FILE {
            return None;
        }
        let bytes = fs::read(path).ok()?;
        Some((!bytes.is_empty()).then_some(bytes))
    }

    /// Stores a tile (best effort: a cache that cannot be written is a cache that misses).
    pub fn write(&self, cid: &str, group: u16, id: TileId, tile: Option<&[u8]>) {
        let Some(path) = self.file(cid, group, id) else {
            return;
        };
        let Some(folder) = path.parent() else { return };
        if make_private_dirs(folder).is_err() {
            return;
        }
        // A reader never sees half a tile: write beside it and rename.
        let temp = folder.join(format!(
            ".{}.tmp",
            path.file_name()
                .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
        ));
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
    let mut dirs = fs::DirBuilder::new();
    dirs.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut dirs, 0o700);
    dirs.create(folder)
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
    fn get_named(&self, cid: &str, group: &str, id: TileId) -> Result<Option<Vec<u8>>, String> {
        // A group built on request is named by its build and lives in the memory of the layer:
        // the disk keeps the layout tiles only.
        self.inner.get_named(cid, group, id)
    }

    fn get(&self, cid: &str, group: u16, id: TileId) -> Result<Option<Vec<u8>>, String> {
        if let Some(hit) = self.disk.read(cid, group, id) {
            return Ok(hit);
        }
        let tile = self.inner.get(cid, group, id)?;
        self.disk.write(cid, group, id, tile.as_deref());
        Ok(tile)
    }

    fn get_many(
        &self,
        cid: &str,
        id: TileId,
        groups: &[u16],
    ) -> Result<Vec<Option<Vec<u8>>>, String> {
        let mut out: Vec<Option<Option<Vec<u8>>>> =
            groups.iter().map(|g| self.disk.read(cid, *g, id)).collect();
        // One message for the groups the disk does not have.
        let missing: Vec<u16> = groups
            .iter()
            .zip(&out)
            .filter(|(_, o)| o.is_none())
            .map(|(g, _)| *g)
            .collect();
        if !missing.is_empty() {
            let got = self.inner.get_many(cid, id, &missing)?;
            let mut got = got.into_iter();
            for (g, slot) in groups.iter().zip(out.iter_mut()) {
                if slot.is_none() {
                    let blob = got.next().ok_or("the reply has fewer blobs than asked")?;
                    self.disk.write(cid, *g, id, blob.as_deref());
                    *slot = Some(blob);
                }
            }
        }
        Ok(out.into_iter().map(Option::unwrap_or_default).collect())
    }

    fn forget(&self, cid: &str, group: u16, id: TileId) {
        self.disk.remove(cid, group, id);
        self.inner.forget(cid, group, id);
    }
}

/// The tiles of a static snapshot: one file per group of a tile, named by `webfiles::tile_file`.
/// A tile that the index does not list is empty; a file that has not arrived fails with
/// [`PENDING`].
pub struct WebSource {
    store: std::sync::Arc<crate::webnet::Store>,
}

impl WebSource {
    /// A source over `store`.
    #[must_use]
    pub fn new(store: std::sync::Arc<crate::webnet::Store>) -> Self {
        Self { store }
    }

    /// The file of `group` of tile `id`, `None` for an empty tile.
    fn read(&self, group: &str, id: TileId) -> Option<String> {
        use crate::webfiles::{TileState, tile_file};
        match self.store.index().tile(group, id.z, id.x, id.y) {
            TileState::Empty => None,
            TileState::File => Some(tile_file(group, id.z, id.x, id.y)),
        }
    }
}

impl TileSource for WebSource {
    fn get(&self, cid: &str, group: u16, id: TileId) -> Result<Option<Vec<u8>>, String> {
        self.get_named(cid, &sc_tiles::group_name(group), id)
    }

    fn get_named(&self, cid: &str, group: &str, id: TileId) -> Result<Option<Vec<u8>>, String> {
        if cid != self.store.index().cid {
            return Err("not the content id of this snapshot".into());
        }
        let Some(file) = self.read(group, id) else {
            return Ok(None);
        };
        take(self.store.take(&file))
    }

    fn get_many(
        &self,
        cid: &str,
        id: TileId,
        groups: &[u16],
    ) -> Result<Vec<Option<Vec<u8>>>, String> {
        if cid != self.store.index().cid {
            return Err("not the content id of this snapshot".into());
        }
        let files: Vec<Option<String>> = groups
            .iter()
            .map(|g| self.read(&sc_tiles::group_name(*g), id))
            .collect();
        // Every file is asked for, also after the first that is missing, so that the fetches run
        // side by side.
        let missing = files
            .iter()
            .flatten()
            .filter(|f| !self.store.has(f))
            .count();
        if missing > 0 {
            return Err(PENDING.to_owned());
        }
        files
            .iter()
            .map(|f| f.as_ref().map_or(Ok(None), |f| take(self.store.take(f))))
            .collect()
    }

    fn generation(&self) -> u64 {
        self.store.generation()
    }
}

fn take(l: crate::webnet::Lookup) -> Result<Option<Vec<u8>>, String> {
    match l {
        crate::webnet::Lookup::Bytes(b) => Ok(Some(b.to_vec())),
        crate::webnet::Lookup::Pending => Err(PENDING.to_owned()),
        crate::webnet::Lookup::Failed(e) => Err(e),
    }
}
