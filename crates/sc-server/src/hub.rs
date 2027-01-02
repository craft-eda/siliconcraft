//! The published views of the server: the current one and, for a while, the one before it.
//!
//! A view is a snapshot of the design with its pyramid. Its content id names it in every URL, so
//! a client that still holds the id of the previous view keeps being served until nobody has asked
//! for it for `previous_ttl`. At most two views exist; the file of a pyramid that was built by the
//! live server is removed when its view is dropped.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};
use std::time::{Duration, Instant};

use craft_db::Snapshot;
use sc_tiles::{Archive, Meta, TileId};
use tokio::sync::watch;

use crate::Config;
use crate::on_demand::OnDemand;

pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A reading of the wall clock. It decides when a previous view is dropped and never reaches an
/// answer of a route.
pub(crate) struct Clock(Instant);

impl Clock {
    #[allow(
        clippy::disallowed_methods,
        reason = "decides when an old view is dropped; never reaches a result"
    )]
    pub(crate) fn now() -> Self {
        Self(Instant::now())
    }

    pub(crate) fn elapsed(&self) -> Duration {
        self.0.elapsed()
    }
}

/// Where the layout tiles of a view come from.
#[derive(Clone)]
pub(crate) enum Tiles {
    /// The pyramid, built before the view was published.
    Pyramid(Arc<Archive>),
    /// Each tile is built when it is asked for.
    OnDemand(Arc<OnDemand>),
}

impl Tiles {
    pub(crate) fn meta(&self) -> &Meta {
        match self {
            Tiles::Pyramid(archive) => archive.meta(),
            Tiles::OnDemand(tiles) => tiles.meta(),
        }
    }
}

/// One published state: a snapshot, its tiles and the content id of the tiles.
pub(crate) struct View {
    pub(crate) snapshot: Arc<Snapshot>,
    pub(crate) tiles: Tiles,
    pub(crate) cid: String,
    /// Counts the views published so far; the first is 0.
    pub(crate) epoch: u64,
    /// The tiles whose bytes differ from the view before, or `None` when that is not known or
    /// there are too many to list (a client then takes every tile as changed).
    pub(crate) changed: Option<Vec<TileId>>,
    #[allow(dead_code, reason = "held so the file lives as long as the view")]
    file: Option<Arc<OwnedFile>>,
    asked: Mutex<Clock>,
    /// The rows of each net, built by the first query that starts from a net. It lives and
    /// dies with the view, so a content id switch drops it.
    pub(crate) net_index: Arc<sc_cmd_view::inspect::LazyNetIndex>,
    /// The names of the view, built by the first query that needs one.
    pub(crate) object_index: Arc<sc_cmd_view::inspect::ObjectIndex>,
    /// The hierarchy of the view: its index, built by the first query that needs it, and the
    /// colours and selection of the window, the command line and agents.
    pub(crate) hier: Arc<sc_cmd_view::hier::ViewHier>,
    /// The jobs of this view (the timer, the rule check of each scope), each built on the first
    /// request that needs it. They die with the view, and a build that is running is cancelled
    /// when the view stops being the current one.
    pub(crate) jobs: crate::job::Jobs,
    /// The knobs of the view: its timer is built with them and its commands run with them.
    pub(crate) knobs: Arc<craft_api::knob::KnobValues>,
}

impl View {
    pub(crate) fn new(
        snapshot: Arc<Snapshot>,
        tiles: Tiles,
        epoch: u64,
        changed: Option<Vec<TileId>>,
        file: Option<Arc<OwnedFile>>,
        set: &craft_api::knob::KnobValues,
    ) -> Self {
        let cid = sc_tiles::hex(&tiles.meta().content_id);
        let world = tiles.meta().world;
        let knobs = Arc::new(sc_app::served_timing::knobs_for(set));
        Self {
            snapshot,
            tiles,
            cid,
            epoch,
            changed,
            file,
            asked: Mutex::new(Clock::now()),
            net_index: Arc::default(),
            object_index: Arc::default(),
            hier: Arc::new(sc_cmd_view::hier::ViewHier::for_world(world)),
            jobs: crate::job::Jobs::new(epoch, &knobs),
            knobs,
        }
    }

    fn touch(&self) {
        *lock(&self.asked) = Clock::now();
    }

    fn idle(&self) -> Duration {
        lock(&self.asked).elapsed()
    }
}

/// A pyramid file that the live server built. Views that have the same content id share one of
/// these, and the file is removed when the last of them is dropped.
pub(crate) struct OwnedFile(pub(crate) PathBuf);

impl Drop for OwnedFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

struct Views {
    current: Arc<View>,
    previous: Option<Arc<View>>,
}

/// The views, the epoch counter clients wait on, and the limits.
pub(crate) struct Hub {
    views: RwLock<Views>,
    epoch: watch::Sender<u64>,
    pub(crate) config: Config,
}

/// The tiles of which some group differs between two archives, or `None` when the grids differ or
/// more than `cap` tiles differ.
fn changed_tiles(old: &Archive, new: &Archive, cap: usize) -> Option<Vec<TileId>> {
    if old.meta().world != new.meta().world {
        return None;
    }
    let mut changed = Vec::new();
    for (id, group) in new.ids() {
        if old.hash(id, group) != new.hash(id, group) {
            changed.push(id);
        }
    }
    for (id, group) in old.ids() {
        if new.hash(id, group).is_none() {
            changed.push(id);
        }
    }
    changed.sort();
    changed.dedup();
    if changed.len() > cap {
        return None;
    }
    Some(changed)
}

impl Hub {
    pub(crate) fn new(first: View, config: Config) -> Self {
        Self {
            views: RwLock::new(Views {
                current: Arc::new(first),
                previous: None,
            }),
            epoch: watch::channel(0).0,
            config,
        }
    }

    fn read(&self) -> std::sync::RwLockReadGuard<'_, Views> {
        self.views.read().unwrap_or_else(PoisonError::into_inner)
    }

    fn write(&self) -> std::sync::RwLockWriteGuard<'_, Views> {
        self.views.write().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn current(&self) -> Arc<View> {
        Arc::clone(&self.read().current)
    }

    /// The current view and the previous one, read together so they are never the same view.
    pub(crate) fn pair(&self) -> (Arc<View>, Option<Arc<View>>) {
        self.expire();
        let views = self.read();
        (Arc::clone(&views.current), views.previous.clone())
    }

    /// The previous view, unless nobody asked for it for `previous_ttl`.
    pub(crate) fn previous(&self) -> Option<Arc<View>> {
        self.expire();
        self.read().previous.clone()
    }

    pub(crate) fn subscribe(&self) -> watch::Receiver<u64> {
        self.epoch.subscribe()
    }

    fn expire(&self) {
        let stale = self
            .read()
            .previous
            .as_ref()
            .is_some_and(|p| p.idle() > self.config.previous_ttl);
        if stale {
            self.write().previous = None;
        }
    }

    /// The view that has content id `cid`: the current one, or the previous one (which counts as
    /// asked for).
    pub(crate) fn view_for(&self, cid: &str) -> Option<Arc<View>> {
        let current = self.current();
        if current.cid.eq_ignore_ascii_case(cid) {
            return Some(current);
        }
        let previous = self.previous()?;
        if previous.cid.eq_ignore_ascii_case(cid) {
            previous.touch();
            return Some(previous);
        }
        None
    }

    /// Publishes a new view. The current view becomes the previous one and the one before that is
    /// dropped. Returns the new epoch, or `None` when the pyramid has the content id of the
    /// current view (nothing to publish).
    pub(crate) fn publish(
        &self,
        snapshot: Arc<Snapshot>,
        archive: Arc<Archive>,
        file: Option<Arc<OwnedFile>>,
    ) -> Option<u64> {
        let mut views = self.write();
        let cid = sc_tiles::hex(&archive.meta().content_id);
        if views.current.cid == cid {
            return None;
        }
        let epoch = views.current.epoch + 1;
        let changed = match &views.current.tiles {
            Tiles::Pyramid(old) => changed_tiles(old, &archive, self.config.max_changed_tiles),
            Tiles::OnDemand(_) => None,
        };
        let next = Arc::new(View::new(
            snapshot,
            Tiles::Pyramid(archive),
            epoch,
            changed,
            file,
            &self.config.knobs,
        ));
        let old = std::mem::replace(&mut views.current, next);
        old.touch();
        // The content id switched: a build for the old one is not wanted any more.
        old.jobs.retire();
        old.hier.retire();
        views.previous = Some(old);
        drop(views);
        self.epoch.send_replace(epoch);
        Some(epoch)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The snapshot of `db` and its pyramid, built in `dir`.
    fn pyramid(db: &craft_db::Db, dir: &std::path::Path) -> (Arc<Snapshot>, Arc<Archive>) {
        let snap = Arc::new(db.snapshot());
        let p = crate::pyramid::build_by_content(dir, &snap.design, 1).unwrap();
        (snap, Arc::new(p.archive))
    }

    /// I4: a view that stops being the current one stops the background build of its hierarchy
    /// pyramid, as it cancels its jobs.
    #[test]
    fn a_view_that_stops_being_current_stops_its_hierarchy_build() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = crate::testing::wired_db(dir.path());
        let config = Config::default();
        let (snap, archive) = pyramid(&db, dir.path());
        let hub = Hub::new(
            View::new(snap, Tiles::Pyramid(archive), 0, None, None, &config.knobs),
            config,
        );
        let old = hub.current();
        assert!(!old.hier.retired());
        let mut t = db.begin();
        t.place(
            craft_core::id::InstId::new(0),
            craft_core::geom::Point { x: 3000, y: 200 },
            craft_core::geom::Orient::N,
            craft_db::PlaceStatus::Placed,
        )
        .unwrap();
        let _ = t.commit("move");
        let (snap, archive) = pyramid(&db, dir.path());
        assert_eq!(hub.publish(snap, archive, None), Some(1));
        assert!(old.hier.retired(), "the old view stops its build");
        assert!(!hub.current().hier.retired(), "the new one builds");
    }
}
