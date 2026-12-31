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

/// The lengths of the runs of one layer, for the share of its wire length that lies in runs of
/// at least a given length.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LengthLaw {
    /// The run lengths in um, ascending.
    lens: Vec<f64>,
    /// `tail[i]` is the length of the runs `i..` in um; one more entry than `lens`, ending in 0.
    tail: Vec<f64>,
}

impl LengthLaw {
    /// The law of the runs of `lengths` (um, any order).
    #[must_use]
    pub fn new(mut lengths: Vec<f64>) -> Self {
        lengths.sort_by(f64::total_cmp);
        let mut tail = vec![0.0; lengths.len() + 1];
        for i in (0..lengths.len()).rev() {
            tail[i] = tail[i + 1] + lengths[i];
        }
        Self {
            lens: lengths,
            tail,
        }
    }

    /// The share of the wire length that lies in runs of at least `min_um`; 0 for no wire.
    #[must_use]
    pub fn share_at_least(&self, min_um: f64) -> f64 {
        let total = self.tail.first().copied().unwrap_or(0.0);
        if total <= 0.0 {
            return 0.0;
        }
        let i = self.lens.partition_point(|&l| l < min_um);
        self.tail[i] / total
    }
}

/// The expected capacitance per um of every routing layer in every tile.
#[derive(Clone, Debug)]
pub struct RateField {
    grid: TileGrid,
    layers: Vec<LayerRate>,
    c: Vec<Vec<f64>>,
    /// The diagonal fringe per um that a run of at least `source_min_um` has as the source.
    src: Vec<Vec<f64>>,
    source_min_um: Vec<f64>,
}

impl RateField {
    /// The field of `layers` (lowest first) on `grid` from their occupancy.
    #[must_use]
    pub fn build(
        grid: &TileGrid,
        expect: &Expect,
        layers: &[LayerRate],
        occ: &[LayerOcc],
        laws: &[LengthLaw],
    ) -> Self {
        let tiles = grid.len();
        let mut rate: Vec<Vec<f64>> = vec![vec![0.0; tiles]; layers.len()];
        let mut src: Vec<Vec<f64>> = vec![vec![0.0; tiles]; layers.len()];
        let source_min_um: Vec<f64> = layers
            .iter()
            .map(|l| expect.source_overlap_um(l.metal))
            .collect();
        let metals = expect.metal_count();
        for l in 0..layers.len() {
            let mut out = std::mem::take(&mut rate[l]);
            let mut out_src = std::mem::take(&mut src[l]);
            for_chunks_mut(&mut out_src, TILE_GRAIN, |start, chunk| {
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
                    // The overlap blocks on layer `k` carry the threshold when the wires of `k`
                    // that they lie under are long enough: the share of its wire length in
                    // runs of at least the overlap the threshold needs.
                    *v = expect
                        .diag_as_source(layers[l].metal, &fills)
                        .iter()
                        .map(|&(k, rate)| {
                            let share = layers
                                .iter()
                                .position(|x| x.metal == k)
                                .and_then(|j| laws.get(j))
                                .map_or(0.0, |law| law.share_at_least(source_min_um[l]));
                            rate * share
                        })
                        .sum();
                }
            });
            src[l] = out_src;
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
                    let others =
                        f64::from(o.supply[tile]) + (f64::from(o.signal[tile]) - 1.0).max(0.0);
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
            src,
            source_min_um,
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

    /// The diagonal fringe per um in fF that a run of layer `layer` in `tile` has as the source
    /// (only for a run of at least [`RateField::source_min_um`]).
    #[must_use]
    pub fn c_src_per_um(&self, layer: usize, tile: Tile) -> f64 {
        self.src[layer][tile as usize]
    }

    /// The length in um from which a run of `layer` has the diagonal term as a source.
    #[must_use]
    pub fn source_min_um(&self, layer: usize) -> f64 {
        self.source_min_um[layer]
    }

    /// The capacitance per um in fF of layer `layer` in `tile`.
    #[must_use]
    pub fn c_per_um(&self, layer: usize, tile: Tile) -> f64 {
        self.c[layer][tile as usize]
    }
}
