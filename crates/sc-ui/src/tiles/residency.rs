//! What the GPU holds, as a state machine that needs no GPU.
//!
//! The core hands the paint callback a list of operations. A callback egui drops (a discarded
//! pass) must not lose work, so the core keeps every operation until the callback that carried
//! it says it was applied (`ack`), and sends the whole list again until then. Applying a list is
//! safe to repeat. Every list names the content id it is for: a GPU that holds another id clears
//! itself first, so a lost clear can never leave tiles of an old pyramid on screen.
//!
//! An upload carries the decoded blob with its rasters. It is the only decoded copy of the
//! rasters on the CPU, and the GPU takes them out of it as it writes them to its textures, so a
//! frame that uploads many tiles never holds the rasters and their textures together. A GPU that
//! loses its textures later gets a new upload decoded again from the cached bytes.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use sc_tiles::{Layer, Raster};

use super::{Key, Loaded};

/// A decoded blob on its way to the GPU: what the window reads of it and its rasters.
#[derive(Debug)]
pub struct Upload {
    /// What the window reads of the blob (the core keeps it while the blob is kept).
    pub loaded: Arc<Loaded>,
    /// The rasters of the blob, held until the GPU takes them ([`Upload::take_rasters`]).
    pub rasters: Mutex<Vec<(Layer, Raster)>>,
    /// What a route map tile is drawn as (the instances are made from it at the upload).
    pub heat: crate::kit::overlay::heat::HeatView,
}

impl Upload {
    /// The blob.
    #[must_use]
    pub fn key(&self) -> Key {
        (self.loaded.group, self.loaded.id)
    }

    /// Takes the rasters out: the GPU writes them to its textures once.
    pub fn take_rasters(&self) -> Vec<(Layer, Raster)> {
        std::mem::take(&mut *self.rasters.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// The bytes of the rasters still held.
    #[must_use]
    pub fn raster_bytes(&self) -> usize {
        self.rasters
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
            * sc_tiles::RASTER_BYTES
    }
}

/// One step the GPU takes, in order.
#[derive(Clone)]
pub enum GpuOp {
    /// Free every tile.
    Clear,
    /// Upload a tile (nothing happens if it is resident).
    Upload(Arc<Upload>),
    /// Free a blob.
    Evict(Key),
}

/// What the GPU has to do before it draws the next frame.
#[derive(Clone)]
pub struct GpuWork {
    /// The pyramid the operations and the draws are for.
    pub cid: Arc<str>,
    /// The number of this list; the callback stores it in `ack` once it has applied the list.
    pub seq: u64,
    /// The steps, in order.
    pub ops: Vec<GpuOp>,
    /// Where the callback says what it applied.
    pub ack: Arc<AtomicU64>,
}

/// The tiles resident on the GPU, with the content id they belong to.
pub struct Residency<T> {
    cid: Option<Arc<str>>,
    /// The resident tiles.
    pub tiles: HashMap<Key, T>,
    /// The bytes of the resident tiles, by the size given to [`Residency::apply_sized`].
    pub bytes: u64,
}

impl<T> Default for Residency<T> {
    fn default() -> Self {
        Self {
            cid: None,
            tiles: HashMap::new(),
            bytes: 0,
        }
    }
}

impl<T> Residency<T> {
    /// Applies a list (again, if it was sent before) and acknowledges it. `make` builds the
    /// resident form of an uploaded tile.
    #[cfg(test)]
    pub fn apply(&mut self, work: &GpuWork, make: impl FnMut(&Upload) -> T) {
        self.apply_sized(work, make, |_| 0);
    }

    /// Applies a list (again, if it was sent before) and acknowledges it, keeping the running
    /// total of the `size` of the resident tiles in `bytes` (constant work per operation).
    pub fn apply_sized(
        &mut self,
        work: &GpuWork,
        mut make: impl FnMut(&Upload) -> T,
        size: impl Fn(&T) -> u64,
    ) {
        if self.cid.as_deref() != Some(&*work.cid) {
            self.tiles.clear();
            self.bytes = 0;
            self.cid = Some(Arc::clone(&work.cid));
        }
        for op in &work.ops {
            match op {
                GpuOp::Clear => {
                    self.tiles.clear();
                    self.bytes = 0;
                }
                GpuOp::Upload(u) => {
                    if let std::collections::hash_map::Entry::Vacant(e) = self.tiles.entry(u.key())
                    {
                        let t = make(u);
                        self.bytes += size(&t);
                        e.insert(t);
                    }
                }
                GpuOp::Evict(id) => {
                    if let Some(t) = self.tiles.remove(id) {
                        self.bytes -= size(&t);
                    }
                }
            }
        }
        work.ack.fetch_max(work.seq, Ordering::SeqCst);
    }
}
