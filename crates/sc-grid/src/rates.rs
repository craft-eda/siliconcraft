//! The wire rate field: the expected capacitance per um of a wire on each routing layer in each
//! tile, from how full the tracks of the tiles are.
//!
//! [`RateField::build`] applies the model of [`sc_rcx_rules::Expect`] to the occupancy of every
//! tile: the signal tracks and the supply and blocked tracks of each layer. A wire in a tile
//! then costs its length times the rate of its layer there; the field is the one place that
//! knows the model, so a net sum over a global route and the estimate of the timer read the
//! same numbers.
//!
//! The neighbour occupancy of a wire is conditioned on the wire itself: of the `N` tracks of
//! the tile on its layer, `s` are occupied by signal wires (the wire among them when the layer
//! is used at all) and `b` by supply and blockages, so the other tracks are occupied with
//! probability `(b + max(s - 1, 0)) / (N - 1)`. The context takes the fill `s / N` and `b / N`
//! of every layer in the tile.
//!
//! Work: one model evaluation per tile and layer, in parallel over chunks of tiles; the result
//! does not depend on the thread count. Memory: 8 bytes per tile and layer.

use sc_kernel::for_chunks_mut;
use sc_rcx_rules::{Expect, Fill};

use crate::tiles::{Tile, TileGrid};

/// The tiles per task of the build.
const TILE_GRAIN: usize = 1 << 10;

/// What the rate of a layer needs besides the fill.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayerRate {
    /// The metal number of the layer in the rules, from 1.
    pub metal: usize,
    /// The default width of a wire in um.
    pub width_um: f64,
    /// The resistance of the wire in kOhm per um.
    pub r_kohm_per_um: f64,
    /// The resistance of the via stack from this layer to the next one in kOhm.
    pub via_up_kohm: f64,
    /// The resistance of the via stack from the layer below this one in the library (the pin
    /// layer for the lowest layer of the route) to this one in kOhm.
    pub via_down_kohm: f64,
}

/// The occupancy of one layer, in tracks per tile.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LayerOcc {
    /// The tracks used by signal wires.
    pub signal: Vec<f32>,
    /// The tracks taken by supply wiring and blockages.
    pub supply: Vec<f32>,
    /// The tracks of the tile before any blockage.
    pub tracks: Vec<f32>,
}

/// The expected capacitance per um of every routing layer in every tile.
#[derive(Clone, Debug)]
pub struct RateField {
    grid: TileGrid,
    layers: Vec<LayerRate>,
    c: Vec<Vec<f64>>,
}

impl RateField {
    /// The field of `layers` (lowest first) on `grid` from their occupancy.
    #[must_use]
    pub fn build(grid: &TileGrid, expect: &Expect, layers: &[LayerRate], occ: &[LayerOcc]) -> Self {
        let tiles = grid.len();
        let mut rate: Vec<Vec<f64>> = vec![vec![0.0; tiles]; layers.len()];
        let metals = expect.metal_count();
        for l in 0..layers.len() {
            let mut out = std::mem::take(&mut rate[l]);
            for_chunks_mut(&mut out, TILE_GRAIN, |start, chunk| {
                let mut fills = vec![Fill::default(); metals];
                for (k, v) in chunk.iter_mut().enumerate() {
                    let tile = start + k;
                    for (j, lr) in layers.iter().enumerate() {
                        let o = &occ[j];
                        let n = f64::from(o.tracks[tile]).max(1.0);
                        if let Some(f) = fills.get_mut(lr.metal.wrapping_sub(1)) {
                            *f = Fill {
                                signal: (f64::from(o.signal[tile]) / n).clamp(0.0, 1.0),
                                supply: (f64::from(o.supply[tile]) / n).clamp(0.0, 1.0),
                            };
                        }
                    }
                    let o = &occ[l];
                    let n = f64::from(o.tracks[tile]);
                    let others = f64::from(o.supply[tile]) + (f64::from(o.signal[tile]) - 1.0).max(0.0);
                    let p = if n > 1.0 { others / (n - 1.0) } else { 1.0 };
                    *v = expect.rate(layers[l].metal, p, &fills);
                }
            });
            rate[l] = out;
        }
        Self {
            grid: grid.clone(),
            layers: layers.to_vec(),
            c: rate,
        }
    }

    /// The grid of the field.
    #[must_use]
    pub fn grid(&self) -> &TileGrid {
        &self.grid
    }

    /// The layers, lowest first.
    #[must_use]
    pub fn layers(&self) -> &[LayerRate] {
        &self.layers
    }

    /// The capacitance per um in fF of layer `layer` in `tile`.
    #[must_use]
    pub fn c_per_um(&self, layer: usize, tile: Tile) -> f64 {
        self.c[layer][tile as usize]
    }
}
