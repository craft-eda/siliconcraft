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

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use sc_api::diag::Diagnostic;
use sc_db::Design;

pub(crate) use commands::add_all;
pub use index::HierIndex;

/// The hierarchy state of one view.
#[derive(Debug, Default)]
pub struct ViewHier {
    index: OnceLock<Result<Arc<HierIndex>, Diagnostic>>,
    builds: AtomicU32,
    store: Mutex<colour::Store>,
    /// The world of the tiles of the view, when it is served: the raster levels of the colour layer
    /// and their pyramid are built for it in the background right after the index.
    world: Option<sc_tiles::World>,
}

impl ViewHier {
    /// The hierarchy of a served view whose tiles cover `world`.
    #[must_use]
    pub fn for_world(world: sc_tiles::World) -> ViewHier {
        ViewHier {
            world: Some(world),
            ..ViewHier::default()
        }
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
                if let (Ok(h), Some(world)) = (&built, self.world) {
                    let h = Arc::clone(h);
                    // An error is kept in the slot and given to the tile that asks.
                    let _ = std::thread::Builder::new()
                        .name("hier-cover".to_owned())
                        .spawn(move || {
                            let _ = h.cover(&world);
                        });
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
