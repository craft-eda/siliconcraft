//! A read-only census of an archive: per level and layer, how many tiles are vector only,
//! raster only, or raster with a vector overlay.

use crate::{Archive, DecodeError, Layer, Limits, decode};

/// Counts of one layer at one level.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LayerCount {
    /// Tiles whose layer is vectors only.
    pub vector: u64,
    /// Tiles whose layer is a raster only.
    pub raster: u64,
    /// Tiles whose layer is a raster plus vectors drawn over it.
    pub raster_overlay: u64,
}

/// The census: `levels[z]` has one count per layer in `Layer::ALL` order.
///
/// # Errors
/// The first tile that does not decode.
pub fn stats(a: &Archive) -> Result<Vec<Vec<LayerCount>>, DecodeError> {
    let mut levels =
        vec![vec![LayerCount::default(); Layer::ALL.len()]; usize::from(a.meta().world.zmax) + 1];
    for id in a.ids() {
        let Some(bytes) = a.get(id) else { continue };
        let tile = decode(bytes, &Limits::default())?;
        for layer in Layer::ALL {
            let v = tile.vectors.iter().any(|x| x.0 == layer && !x.1.is_empty());
            let r = tile.rasters.iter().any(|x| x.0 == layer);
            let c = &mut levels[usize::from(id.z)][layer as usize];
            match (v, r) {
                (true, false) => c.vector += 1,
                (false, true) => c.raster += 1,
                (true, true) => c.raster_overlay += 1,
                (false, false) => {}
            }
        }
    }
    Ok(levels)
}
