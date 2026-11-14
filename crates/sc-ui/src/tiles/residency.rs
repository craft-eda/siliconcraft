//! What the GPU holds, as a state machine that needs no GPU.
//!
//! The core hands the paint callback a list of operations. A callback egui drops (a discarded
//! pass) must not lose work, so the core keeps every operation until the callback that carried
//! it says it was applied (`ack`), and sends the whole list again until then. Applying a list is
//! safe to repeat. Every list names the content id it is for: a GPU that holds another id clears
//! itself first, so a lost clear can never leave tiles of an old pyramid on screen.
//!
//! An upload carries the decoded blob with its rasters. It is the only decoded copy of the
//! rasters on the CPU: the core drops the operation once the GPU has acknowledged it, and the
//! rasters with it.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use sc_tiles::{Layer, Raster};

use super::{Key, Loaded};

/// A decoded blob on its way to the GPU: what the window reads of it and its rasters.
#[derive(Debug)]
pub struct Upload {
    /// What the window reads of the blob (the core keeps it while the blob is kept).
    pub loaded: Arc<Loaded>,
    /// The rasters of the blob, held only until the upload is acknowledged.
    pub rasters: Vec<(Layer, Raster)>,
}

impl Upload {
    /// The blob.
    #[must_use]
    pub fn key(&self) -> Key {
        (self.loaded.group, self.loaded.id)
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
}

impl<T> Default for Residency<T> {
    fn default() -> Self {
        Self {
            cid: None,
            tiles: HashMap::new(),
        }
    }
}

impl<T> Residency<T> {
    /// Applies a list (again, if it was sent before) and acknowledges it. `make` builds the
    /// resident form of an uploaded tile.
    pub fn apply(&mut self, work: &GpuWork, mut make: impl FnMut(&Upload) -> T) {
        if self.cid.as_deref() != Some(&*work.cid) {
            self.tiles.clear();
            self.cid = Some(Arc::clone(&work.cid));
        }
        for op in &work.ops {
            match op {
                GpuOp::Clear => self.tiles.clear(),
                GpuOp::Upload(u) => {
                    self.tiles.entry(u.key()).or_insert_with(|| make(u));
                }
                GpuOp::Evict(id) => {
                    self.tiles.remove(id);
                }
            }
        }
        work.ack.fetch_max(work.seq, Ordering::SeqCst);
    }
}
