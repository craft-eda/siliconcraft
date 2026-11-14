//! The hierarchy of a served view: the index of the recorded instance tree (`index`), the colours
//! and the selection (`colour`), the tile layer that draws them (`tile`) and the commands that
//! change them (`view.colour`, `view.select`). One [`ViewHier`] belongs to one content id: the
//! index is built by the first request that needs it, and the colours live as long as the view.

pub mod colour;
pub(crate) mod commands;
pub mod cover;
pub mod index;
#[cfg(test)]
mod tests;
pub mod tile;
pub mod trigram;

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use sc_api::diag::Diagnostic;
use sc_db::Design;

pub(crate) use commands::add_all;
pub use index::HierIndex;

/// The hierarchy state of one view.
///
/// Memory of the background build of the pyramid: one build per view, and a view that is
/// retired (no longer the current one) or dropped stops its build within one pass of
/// [`cover::Cover::build_until`] and lets its index go. So the builds that run are those of the
/// views that exist (the server keeps two at most), plus a stopped one that has not seen it yet.
#[derive(Debug, Default)]
pub struct ViewHier {
    index: OnceLock<Result<Arc<HierIndex>, Diagnostic>>,
    builds: AtomicU32,
    store: Mutex<colour::Store>,
    /// The world of the tiles of the view, when it is served: the raster levels of the colour layer
    /// and their pyramid are built for it in the background right after the index.
    world: Option<sc_tiles::World>,
    /// Set when the view is retired or dropped: the background build stops.
    stop: Arc<AtomicBool>,
    /// The thread of the background build.
    builder: Mutex<Option<std::thread::JoinHandle<()>>>,
    /// The most cells of a vector tile of the index, in the tests.
    #[cfg(test)]
    vector_max: Option<usize>,
}

impl Drop for ViewHier {
    fn drop(&mut self) {
        // Not joined: a drop must not wait for a pass of the build (the server drops a view while
        // it publishes the next one).
        self.stop.store(true, Ordering::SeqCst);
    }
}

impl ViewHier {
    /// The hierarchy of a served view whose tiles cover `world`.
    #[must_use]
    pub fn for_world(world: sc_tiles::World) -> ViewHier {
        ViewHier {
            index: OnceLock::new(),
            builds: AtomicU32::new(0),
            store: Mutex::default(),
            world: Some(world),
            stop: Arc::default(),
            builder: Mutex::new(None),
            #[cfg(test)]
            vector_max: None,
        }
    }

    /// [`ViewHier::for_world`] whose index has vector tiles of at most `vector_max` cells.
    #[cfg(test)]
    pub(crate) fn for_world_with(world: sc_tiles::World, vector_max: usize) -> ViewHier {
        let mut v = ViewHier::for_world(world);
        v.vector_max = Some(vector_max);
        v
    }

    /// The view is not the current one any more: the background build of the pyramid stops
    /// within one pass, and none starts. A raster tile asked of the view later builds the pyramid
    /// itself.
    pub fn retire(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }

    /// Whether the view was retired: its background build stops.
    #[must_use]
    pub fn retired(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    /// Waits for the background build of the pyramid, for the tests.
    #[cfg(test)]
    pub(crate) fn join_builder(&self) {
        let held = self
            .builder
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(t) = held {
            let _ = t.join();
        }
    }

    /// The flag the background build reads, for the tests.
    #[cfg(test)]
    pub(crate) fn stop_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.stop)
    }

    /// The index of `d`, built by the first caller; concurrent callers wait for that build. `d` must
    /// be the same design every time. The build runs on the rayon pool, so this must never be
    /// called from a pool thread (the server calls it from its blocking threads). In a served view
    /// the raster levels and the coverage pyramid of its world are then built on a thread of their
    /// own, so no tile request builds them and a tile of a vector level never waits for the
    /// pyramid.
    ///
    /// # Errors
    /// The error of [`HierIndex::build`].
    pub fn index(&self, d: &Design) -> Result<&Arc<HierIndex>, Diagnostic> {
        self.index
            .get_or_init(|| {
                self.builds.fetch_add(1, Ordering::SeqCst);
                let built = HierIndex::build(d).map(Arc::new);
                #[cfg(test)]
                if let (Ok(h), Some(n)) = (&built, self.vector_max) {
                    h.set_vector_max(n);
                }
                if let (Ok(h), Some(world)) = (&built, self.world)
                    && !self.stop.load(Ordering::SeqCst)
                {
                    let h = Arc::clone(h);
                    let stop = Arc::clone(&self.stop);
                    // An error is kept in the slot and given to the tile that asks; a stopped
                    // build keeps nothing.
                    let spawned = std::thread::Builder::new()
                        .name("hier-cover".to_owned())
                        .spawn(move || {
                            let _ = h.cover_until(&world, &|| stop.load(Ordering::Relaxed));
                        });
                    *self
                        .builder
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) = spawned.ok();
                }
                built
            })
            .as_ref()
            .map_err(Clone::clone)
    }

    /// How many times the index was built.
    #[must_use]
    pub fn builds(&self) -> u32 {
        self.builds.load(Ordering::SeqCst)
    }

    /// The colours and selection of the view.
    pub fn store(&self) -> MutexGuard<'_, colour::Store> {
        match self.store.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        }
    }

    /// The tile `id` of the group `hier-<digest>`: `None` for a digest that is not current or
    /// recent, `Some(None)` for an empty tile.
    ///
    /// # Errors
    /// The error of the index or of the tile.
    pub fn tile(
        &self,
        d: &Design,
        digest: &str,
        world: &sc_tiles::World,
        id: sc_tiles::TileId,
    ) -> Result<Option<Option<Vec<u8>>>, Diagnostic> {
        let Some(state) = self.store().by_digest(digest) else {
            return Ok(None);
        };
        let h = self.index(d)?;
        let classes = state.classes(h);
        tile::tile(h, classes, world, id).map(Some)
    }
}

/// The hierarchy state of the view a command runs on: the one of the server, or a fresh one for a
/// session (its index is built for the call).
#[must_use]
pub fn of(ctx: &sc_kernel::Ctx) -> Arc<ViewHier> {
    ctx.env
        .hier
        .as_ref()
        .and_then(|a| Arc::clone(a).downcast::<ViewHier>().ok())
        .unwrap_or_default()
}
