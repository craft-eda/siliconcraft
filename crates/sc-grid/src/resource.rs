//! The resource model: capacity, charges, units and use, defined once.
//!
//! A [`ResourceModel`] holds the capacity a router plans with (free tracks per tile and layer
//! after the reserve of the step), the share of each tile that blockages take, the charges
//! (empty) and the calibration of the model. The capacity per tile is `CUGR`'s free tracks per
//! `GCell`; the edge capacity (the smaller free tracks of two neighbouring `GCells`, NTHU-Route 2.0,
//! NCTU-GR 2.0, CUGR) is derived from it when asked ([`ResourceModel::edge`]) and not kept. The
//! one use function is [`ResourceModel::use_of`]: demand over free track length, with the
//! rule of [`crate::capacity`] for a tile without capacity.
//!
//! # Memory
//!
//! For `L` layers and `T` tiles a layered model holds `4 L T` bytes (the free tracks of the
//! plan, one `u32` per tile and layer) and, when the share of blockages is given, `8 T` bytes
//! (the track length of every tile before blockages, one `i64`); the charges are empty and
//! hold nothing. A model known by its summed free length only ([`ResourceModel::summed`])
//! holds `8 T` bytes and, with blockages, `8 T` more. Nothing depends on the nets or on the
//! thread count. [`memory_bound`] states it and `bytes` counts it; a test keeps the two equal.
//!
//! The grid of a design of 10 million nets is about 4 million `GCells` (`T = 4 * 10^6`) on 8
//! layers: the plan is 128 MB and the share of blockages 32 MB, 160 MB in all, a few
//! percent of the demand maps of a provider (`4 L T` for the first pass and the same again for
//! the current demand of `pattern`) and far below the trees and routes of the nets.

use std::sync::Arc;

use sc_api::diag::Diagnostic;
use sc_kernel::tree_reduce;

use crate::capacity::{CapacityMap, TRACK_FRAC_BITS, coarsen_sum};
use crate::codes::{COARSEN_FACTOR, MODEL_SIZE};
use crate::congestion::DemandView;
use crate::tiles::{Tile, TileGrid};

/// The classes of capacity that a charge takes out of a tile before wires are routed: the
/// access of pins, the nets inside a tile, vias and the power stack.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ChargeClass {
    /// The wiring that reaches the pins.
    PinAccess,
    /// The wire of nets that stay inside one tile.
    LocalNet,
    /// The via stacks.
    Via,
    /// The metal of the power grid.
    PowerStack,
}

/// What the capacity is charged before any wire is routed: one `u32` array of DBU per class
/// and layer in use. Empty: the reserve is applied to the capacity as it always was.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Charges {
    arrays: Vec<(ChargeClass, usize, Vec<u32>)>,
}

impl Charges {
    /// True when nothing is charged.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.arrays.is_empty()
    }

    /// The charge of `layer` in `tile`, summed over the classes, in DBU.
    #[must_use]
    pub fn get(&self, layer: usize, tile: Tile) -> u64 {
        self.arrays
            .iter()
            .filter(|(_, l, _)| *l == layer)
            .map(|(_, _, v)| u64::from(v[tile as usize]))
            .sum()
    }

    /// The bytes held.
    #[must_use]
    pub fn bytes(&self) -> usize {
        self.arrays.iter().map(|(_, _, v)| v.len() * 4).sum()
    }
}

/// The coefficients of the model with their published source. Empty: the model has none.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Calibration {
    rows: Vec<(String, String)>,
}

impl Calibration {
    /// True when the model has no coefficient.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }
}

#[derive(Clone, Debug)]
enum Capacity {
    /// Free tracks per tile and layer.
    Layered(Arc<CapacityMap>),
    /// The free track length over all layers per tile, with `frac_bits` fractional bits.
    Summed(Vec<i64>, u32),
}

/// The bytes a layered model of `layers` layers and `tiles` tiles holds, with the share of
/// blockages when `nominal` is set; with `layers == 0` the summed model of [`ResourceModel::summed`].
#[must_use]
pub fn memory_bound(layers: usize, tiles: usize, nominal: bool) -> usize {
    let cap = if layers == 0 {
        8 * tiles
    } else {
        4 * layers * tiles
    };
    cap + if nominal { 8 * tiles } else { 0 }
}

/// Capacity, charges and calibration on one tile grid, and the use of a demand over them.
#[derive(Clone, Debug)]
pub struct ResourceModel {
    grid: TileGrid,
    cap: Capacity,
    nominal: Option<Vec<i64>>,
    usable: Option<f64>,
    charges: Charges,
    calib: Calibration,
}

/// The tiles per task of a pass over the tiles.
const TILE_GRAIN: usize = 1 << 14;

impl ResourceModel {
    /// The model of the capacity `plan` that a router plans with, after the reserve of the
    /// step. Charges and calibration are empty.
    #[must_use]
    pub fn new(plan: impl Into<Arc<CapacityMap>>) -> ResourceModel {
        let plan: Arc<CapacityMap> = plan.into();
        ResourceModel {
            grid: plan.grid().clone(),
            cap: Capacity::Layered(plan),
            nominal: None,
            usable: None,
            charges: Charges::default(),
            calib: Calibration::default(),
        }
    }

    /// The model of a grid known by the free track length of each tile over all routing
    /// layers, `lengths[t]` in DBU with `frac_bits` fractional bits ([`CapacityMap::lengths`] with
    /// [`TRACK_FRAC_BITS`]). It has no layers.
    ///
    /// # Errors
    /// `GRD0021` when `lengths` has not one value per tile or `frac_bits` is above 30.
    pub fn summed(
        grid: TileGrid,
        lengths: Vec<i64>,
        frac_bits: u32,
    ) -> Result<ResourceModel, Diagnostic> {
        if lengths.len() != grid.len() || frac_bits > 30 {
            return Err(Diagnostic::new(
                MODEL_SIZE,
                format!(
                    "{} capacities for {} tiles, {frac_bits} fractional bits (at most 30)",
                    lengths.len(),
                    grid.len()
                ),
            ));
        }
        Ok(ResourceModel {
            grid,
            cap: Capacity::Summed(lengths, frac_bits),
            nominal: None,
            usable: None,
            charges: Charges::default(),
            calib: Calibration::default(),
        })
    }

    /// The same model with the track length of each tile before any blockage, in the units
    /// of the capacity: the blockage of a tile is then `1 - capacity / nominal`.
    ///
    /// # Errors
    /// `GRD0021` when `nominal` has not one value per tile.
    pub fn with_nominal(mut self, nominal: Vec<i64>) -> Result<ResourceModel, Diagnostic> {
        if nominal.len() != self.grid.len() {
            return Err(Diagnostic::new(
                MODEL_SIZE,
                format!(
                    "{} nominal capacities for {} tiles",
                    nominal.len(),
                    self.grid.len()
                ),
            ));
        }
        self.nominal = Some(nominal);
        Ok(self)
    }

    /// The same model with the usable capacity that a wire ratio divides by, in DBU, when
    /// the caller counts it differently from the sum of the tile capacities.
    #[must_use]
    pub fn with_usable_dbu(mut self, usable: f64) -> ResourceModel {
        self.usable = Some(usable);
        self
    }

    /// The tile grid.
    #[must_use]
    pub fn grid(&self) -> &TileGrid {
        &self.grid
    }

    /// The routing layers; 0 for a summed model.
    #[must_use]
    pub fn layers(&self) -> usize {
        match &self.cap {
            Capacity::Layered(c) => c.layers().len(),
            Capacity::Summed(..) => 0,
        }
    }

    /// The capacity the router plans with: free tracks per tile and layer after the reserve.
    /// `None` for a summed model.
    #[must_use]
    pub fn plan(&self) -> Option<&CapacityMap> {
        match &self.cap {
            Capacity::Layered(c) => Some(c),
            Capacity::Summed(..) => None,
        }
    }

    /// The edge capacity of the plan, derived now ([`CapacityMap::edges`]): `4 L T` transient
    /// bytes, not kept. `None` for a summed model.
    #[must_use]
    pub fn edge(&self) -> Option<CapacityMap> {
        self.plan().map(CapacityMap::edges)
    }

    /// The charges.
    #[must_use]
    pub fn charges(&self) -> &Charges {
        &self.charges
    }

    /// The calibration.
    #[must_use]
    pub fn calibration(&self) -> &Calibration {
        &self.calib
    }

    /// The fractional bits of [`ResourceModel::length_sum`].
    #[must_use]
    pub fn frac_bits(&self) -> u32 {
        match &self.cap {
            Capacity::Layered(_) => TRACK_FRAC_BITS,
            Capacity::Summed(_, f) => *f,
        }
    }

    /// The free track length of `tile` over all layers, in DBU with
    /// [`ResourceModel::frac_bits`] fractional bits.
    #[must_use]
    pub fn length_sum(&self, tile: Tile) -> i64 {
        match &self.cap {
            Capacity::Layered(c) => (0..c.layers().len()).map(|l| c.length(l, tile)).sum(),
            Capacity::Summed(v, _) => v[tile as usize],
        }
    }

    /// The share of the tracks of `tile` that is blocked, from 0 to 1; 1 for a tile with no
    /// track; 0 when the model has no nominal capacity.
    #[must_use]
    pub fn blockage(&self, tile: Tile) -> f64 {
        let c = self.length_sum(tile);
        // Without a nominal capacity every tile is open: its nominal length is its own.
        let n = self.nominal.as_ref().map_or(c, |n| n[tile as usize]);
        if n <= 0 || c <= 0 {
            return 1.0;
        }
        #[allow(clippy::cast_precision_loss, reason = "a length below 2^53")]
        let b = 1.0 - c as f64 / n as f64;
        b.clamp(0.0, 1.0)
    }

    /// The free track length of all tiles over all layers, in DBU: the usable capacity that a
    /// wire ratio divides by.
    #[must_use]
    pub fn usable_dbu(&self) -> f64 {
        if let Some(u) = self.usable {
            return u;
        }
        let n = self.grid.len();
        let idx: Vec<usize> = (0..n.div_ceil(TILE_GRAIN)).collect();
        let total = tree_reduce(
            &idx,
            1,
            |c| {
                c.iter()
                    .flat_map(|&c| c * TILE_GRAIN..((c + 1) * TILE_GRAIN).min(n))
                    .map(|t| {
                        #[allow(clippy::cast_possible_truncation, reason = "below MAX_TILES")]
                        i128::from(self.length_sum(t as Tile))
                    })
                    .sum::<i128>()
            },
            |a, b| a + b,
        )
        .unwrap_or(0);
        #[allow(clippy::cast_precision_loss, reason = "a length for reporting")]
        let t = total as f64;
        t / f64::from(1_u32 << self.frac_bits())
    }

    /// The use of `tile` on `layer` of the plan: the demand `d` and the charges over the free
    /// track length. A tile without capacity is infinite with demand and NaN without
    /// ([`crate::capacity::overflow_stats`] leaves such tiles out).
    ///
    /// # Panics
    /// Panics on a summed model or a layer beyond the plan.
    #[must_use]
    pub fn use_of(&self, d: &dyn DemandView, layer: usize, tile: Tile) -> f64 {
        let Capacity::Layered(c) = &self.cap else {
            panic!("a summed model has no layers");
        };
        let v = d.get(layer, tile) + self.charges.get(layer, tile);
        let len = c.length(layer, tile);
        let num = i128::from(v) << TRACK_FRAC_BITS;
        #[allow(clippy::cast_precision_loss, reason = "a ratio")]
        if len > 0 {
            num as f64 / (i128::from(len) << d.frac_bits()) as f64
        } else if num > 0 {
            f64::INFINITY
        } else {
            f64::NAN
        }
    }

    /// The use of `tile` over all layers: `scale` times the demand `v` of the tile (summed
    /// over layers, with `demand_frac` fractional bits) over its free track length. The
    /// operations are `scale * (v * 2^f) / (c * 2^g)` in `f64`, the order of the placement
    /// passes, so the bits do not change. The caller checks that the tile has capacity.
    #[must_use]
    pub fn use_scaled(&self, demand_frac: u32, v: u64, tile: Tile, scale: f64) -> f64 {
        let up = f64::from(1_u32 << self.frac_bits());
        let down = f64::from(1_u32 << demand_frac);
        #[allow(clippy::cast_precision_loss, reason = "a length below 2^53")]
        let (d, c) = (v as f64, self.length_sum(tile) as f64);
        scale * (d * up) / (c * down)
    }

    /// [`ResourceModel::use_scaled`] with scale 1: the use of `tile` summed over the layers
    /// of `d`, charges not included.
    #[must_use]
    pub fn use_summed(&self, d: &dyn DemandView, tile: Tile) -> f64 {
        let v: u64 = (0..d.layers()).map(|l| d.get(l, tile)).sum();
        self.use_scaled(d.frac_bits(), v, tile, 1.0)
    }

    /// The model on a grid `fx` by `fy` times coarser: plan, nominal capacity and usable
    /// capacity merged.
    ///
    /// # Errors
    /// `GRD0022` for a factor of 0.
    pub fn coarsen(&self, fx: usize, fy: usize) -> Result<ResourceModel, Diagnostic> {
        if fx == 0 || fy == 0 {
            return Err(Diagnostic::new(
                COARSEN_FACTOR,
                format!("the coarsening factors are {fx} by {fy}, at least 1 by 1"),
            ));
        }
        let cap = match &self.cap {
            Capacity::Layered(c) => Capacity::Layered(Arc::new(c.coarsen(fx, fy))),
            Capacity::Summed(v, f) => Capacity::Summed(coarsen_sum(&self.grid, v, fx, fy), *f),
        };
        let grid = self.grid.coarsen(fx, fy);
        Ok(ResourceModel {
            grid,
            cap,
            nominal: self
                .nominal
                .as_ref()
                .map(|n| coarsen_sum(&self.grid, n, fx, fy)),
            usable: self.usable,
            charges: Charges::default(),
            calib: self.calib.clone(),
        })
    }

    /// The bytes held by the arrays of the model.
    #[must_use]
    pub fn bytes(&self) -> usize {
        let cap = match &self.cap {
            Capacity::Layered(c) => c.layers().iter().map(|l| 4 * l.tracks.len()).sum(),
            Capacity::Summed(v, _) => 8 * v.len(),
        };
        cap + self.nominal.as_ref().map_or(0, |n| 8 * n.len()) + self.charges.bytes()
    }

    /// A digest of what the model holds: the grid edges, the free tracks, the share of
    /// blockages, the usable capacity, the charges and the calibration, in canonical bytes. It
    /// stands for the declared inputs of the model (the technology LEF, the tracks and, later,
    /// the calibration table) in the key of an analysis.
    #[must_use]
    pub fn inputs_digest(&self) -> [u8; 32] {
        let mut h = blake3::Hasher::new();
        let [ax, ay] = self.grid.axis();
        for a in [ax, ay] {
            h.update(&(a.edges().len() as u64).to_le_bytes());
            for e in a.edges() {
                h.update(&e.to_le_bytes());
            }
        }
        match &self.cap {
            Capacity::Layered(c) => {
                h.update(&[1]);
                for l in c.layers() {
                    h.update(&[u8::from(l.horizontal)]);
                    for t in &l.tracks {
                        h.update(&t.to_le_bytes());
                    }
                }
            }
            Capacity::Summed(v, f) => {
                h.update(&[2]);
                h.update(&f.to_le_bytes());
                for x in v {
                    h.update(&x.to_le_bytes());
                }
            }
        }
        if let Some(n) = &self.nominal {
            h.update(&[3]);
            for x in n {
                h.update(&x.to_le_bytes());
            }
        }
        if let Some(u) = self.usable {
            h.update(&[4]);
            h.update(&u.to_bits().to_le_bytes());
        }
        for (class, layer, v) in &self.charges.arrays {
            h.update(&[5, *class as u8]);
            h.update(&(*layer as u64).to_le_bytes());
            for x in v {
                h.update(&x.to_le_bytes());
            }
        }
        for (k, s) in &self.calib.rows {
            h.update(&[6]);
            h.update(k.as_bytes());
            h.update(s.as_bytes());
        }
        *h.finalize().as_bytes()
    }
}
