//! The resource model: the capacity every consumer and every router plans with, and the use of
//! a demand over it, defined once.
//!
//! A [`ResourceModel`] holds the free tracks per tile and layer after the reserve of the step
//! (`CUGR`'s free tracks per `GCell`), the share of each tile that blockages take and the usable
//! capacity of a wire ratio. The edge capacity (the smaller free tracks of two neighbouring
//! `GCells`, NTHU-Route 2.0, NCTU-GR 2.0, CUGR) is derived from the tile capacity once, on first
//! use, and kept: the router plans on that same map ([`RouteGrid::from_model` in `sc-route`]), so
//! the capacity of the router and the capacity of the use function are one object.
//!
//! # Use
//!
//! The use of a demand is its length over the free track length it was counted against. A demand
//! on the edges of a router ([`Basis::Edge`]) is divided by the edge capacity of its layer
//! ([`ResourceModel::use_of`], [`ResourceModel::layer_use`]); a demand of the tiles
//! ([`Basis::Tile`], RUDY) is divided by the tile capacity ([`ResourceModel::use_summed`]). A tile
//! without capacity is infinite with demand and NaN without. The demand of a provider says which
//! basis it has ([`DemandView::basis`]), so there is one rule and no second use function.
//!
//! # Memory
//!
//! For `L` layers and `T` tiles a layered model holds `4 L T` bytes (the free tracks of the
//! tile capacity, one `u32` per tile and layer), `4 L T` more once the edge capacity is derived
//! (shared with the router, never copied), and `8 T` bytes when the share of blockages is
//! given (the track length of every tile before blockages, one `i64`). A model known by its
//! summed free length only ([`ResourceModel::summed`]) holds `8 T` bytes and, with blockages, `8 T`
//! more. Nothing depends on the nets or on the thread count. [`memory_bound`] states it and
//! `bytes` counts it; a test keeps the two equal.
//!
//! A design of 10 million nets has about 4 million `GCells` (`T = 4 * 10^6`); on 8 layers the
//! tile capacity is 128 MB, the edge capacity 128 MB and the share of blockages 32 MB, 288 MB in
//! all, against the demand maps of a provider (`4 L T` for the first pass and the same again for
//! the current demand of `pattern`) and far below the trees and routes of the nets.

use std::sync::{Arc, OnceLock};

use craft_api::diag::Diagnostic;
use craft_kernel::tree_reduce;

use crate::capacity::{CapacityMap, LayerUse, TRACK_FRAC_BITS, coarsen_sum};
use crate::codes::{COARSEN_FACTOR, MODEL_SIZE};
use crate::congestion::{Basis, DemandView};
use crate::rank::rank_desc;
use crate::tiles::{Tile, TileGrid};

#[derive(Clone, Debug)]
enum Capacity {
    /// Free tracks per tile and layer, and the edge view derived from them on first use.
    Layered {
        tile: Arc<CapacityMap>,
        edge: OnceLock<Arc<CapacityMap>>,
    },
    /// The free track length over all layers per tile, with `frac_bits` fractional bits.
    Summed(Vec<i64>, u32),
}

/// The bytes a model of `layers` layers and `tiles` tiles holds, with the edge capacity derived
/// when `edge` is set and `blocked` arrays of one length per tile for the share of blockages (the
/// nominal capacity, and the free capacity before the reserve when the model has it); with
/// `layers == 0` the summed model of [`ResourceModel::summed`].
#[must_use]
pub fn memory_bound(layers: usize, tiles: usize, blocked: usize, edge: bool) -> usize {
    let cap = if layers == 0 {
        8 * tiles
    } else {
        4 * layers * tiles * (1 + usize::from(edge))
    };
    cap + 8 * blocked * tiles
}

/// Capacity on one tile grid, and the use of a demand over it.
#[derive(Clone, Debug)]
pub struct ResourceModel {
    grid: TileGrid,
    cap: Capacity,
    nominal: Option<Vec<i64>>,
    unreserved: Option<Vec<i64>>,
    usable: Option<f64>,
}

/// The tiles per task of a pass over the tiles.
const TILE_GRAIN: usize = 1 << 14;

impl ResourceModel {
    /// The model of the tile capacity `tile`, after the reserve of the step.
    #[must_use]
    pub fn new(tile: impl Into<Arc<CapacityMap>>) -> ResourceModel {
        let tile: Arc<CapacityMap> = tile.into();
        ResourceModel {
            grid: tile.grid().clone(),
            cap: Capacity::Layered {
                tile,
                edge: OnceLock::new(),
            },
            nominal: None,
            unreserved: None,
            usable: None,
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
            unreserved: None,
            usable: None,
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

    /// The same model with the free track length of each tile before the reserve, in the units
    /// of the capacity: the blockage of a tile is then `1 - unreserved / nominal`, the share
    /// that obstructions and pins take, not the share the reserve keeps back.
    ///
    /// # Errors
    /// `GRD0021` when `unreserved` has not one value per tile.
    pub fn with_unreserved(mut self, unreserved: Vec<i64>) -> Result<ResourceModel, Diagnostic> {
        if unreserved.len() != self.grid.len() {
            return Err(Diagnostic::new(
                MODEL_SIZE,
                format!(
                    "{} unreserved capacities for {} tiles",
                    unreserved.len(),
                    self.grid.len()
                ),
            ));
        }
        self.unreserved = Some(unreserved);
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
            Capacity::Layered { tile, .. } => tile.layers().len(),
            Capacity::Summed(..) => 0,
        }
    }

    /// The free tracks per tile and layer after the reserve. `None` for a summed model.
    #[must_use]
    pub fn tile(&self) -> Option<&CapacityMap> {
        match &self.cap {
            Capacity::Layered { tile, .. } => Some(tile),
            Capacity::Summed(..) => None,
        }
    }

    /// The edge capacity, the one a router plans on: derived from the tile capacity on first use
    /// ([`CapacityMap::edges`]) and then shared. `None` for a summed model.
    #[must_use]
    pub fn edge(&self) -> Option<&Arc<CapacityMap>> {
        match &self.cap {
            Capacity::Layered { tile, edge } => Some(edge.get_or_init(|| Arc::new(tile.edges()))),
            Capacity::Summed(..) => None,
        }
    }

    /// The fractional bits of [`ResourceModel::length_sum`].
    #[must_use]
    pub fn frac_bits(&self) -> u32 {
        match &self.cap {
            Capacity::Layered { .. } => TRACK_FRAC_BITS,
            Capacity::Summed(_, f) => *f,
        }
    }

    /// The free track length of `tile` over all layers, in DBU with
    /// [`ResourceModel::frac_bits`] fractional bits.
    #[must_use]
    pub fn length_sum(&self, tile: Tile) -> i64 {
        match &self.cap {
            Capacity::Layered { tile: c, .. } => {
                (0..c.layers().len()).map(|l| c.length(l, tile)).sum()
            }
            Capacity::Summed(v, _) => v[tile as usize],
        }
    }

    /// The free track length of the edges into `tile` over all layers, the capacity of a demand
    /// on edges; for a summed model, the tile capacity.
    #[must_use]
    pub fn edge_length_sum(&self, tile: Tile) -> i64 {
        match self.edge() {
            Some(e) => (0..e.layers().len()).map(|l| e.length(l, tile)).sum(),
            None => self.length_sum(tile),
        }
    }

    /// The capacity a demand of `basis` is counted against, over all layers.
    #[must_use]
    pub fn length_on(&self, basis: Basis, tile: Tile) -> i64 {
        match basis {
            Basis::Tile => self.length_sum(tile),
            Basis::Edge => self.edge_length_sum(tile),
        }
    }

    /// The share of the tracks of `tile` that is blocked, from 0 to 1; 1 for a tile with no
    /// track; 0 for a tile with tracks when the model has no nominal capacity.
    #[must_use]
    pub fn blockage(&self, tile: Tile) -> f64 {
        let c = self
            .unreserved
            .as_ref()
            .map_or_else(|| self.length_sum(tile), |u| u[tile as usize]);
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

    /// The use of `tile` on `layer` by the demand `d`: its demand over the free track length of
    /// the layer, on the edge capacity for a demand on edges and the tile capacity for a demand
    /// of tiles. A tile without capacity is infinite with demand and NaN without.
    ///
    /// # Panics
    /// Panics on a summed model or a layer beyond the model.
    #[must_use]
    pub fn use_of(&self, d: &dyn DemandView, layer: usize, tile: Tile) -> f64 {
        let Capacity::Layered { tile: t, edge: e } = &self.cap else {
            panic!("a summed model has no layers");
        };
        let cap = match d.basis() {
            Basis::Tile => t,
            Basis::Edge => e.get_or_init(|| Arc::new(t.edges())),
        };
        let num = i128::from(d.get(layer, tile)) << TRACK_FRAC_BITS;
        let len = cap.length(layer, tile);
        #[allow(clippy::cast_precision_loss, reason = "a ratio")]
        if len > 0 {
            num as f64 / (i128::from(len) << d.frac_bits()) as f64
        } else if num > 0 {
            f64::INFINITY
        } else {
            f64::NAN
        }
    }

    /// The use of one layer: the peak and the 95th percentile, the smallest value that at least
    /// 95 percent of the tiles with capacity do not exceed, over the tiles with capacity only.
    /// It is the figure `route.estimate` reports per layer. One value per tile in parallel,
    /// ranked with [`rank_desc`], so it does not depend on the thread count.
    ///
    /// # Panics
    /// Panics on a summed model or a layer beyond the model.
    #[must_use]
    pub fn layer_use(&self, d: &dyn DemandView, layer: usize) -> LayerUse {
        let n = self.grid.len();
        let mut util: Vec<(f64, usize)> = vec![(f64::NEG_INFINITY, 0); n];
        craft_kernel::for_chunks_mut(&mut util, TILE_GRAIN, |start, chunk| {
            for (k, v) in chunk.iter_mut().enumerate() {
                let t = start + k;
                #[allow(clippy::cast_possible_truncation, reason = "below MAX_TILES")]
                let u = self.use_of(d, layer, t as Tile);
                *v = (if u.is_finite() { u } else { f64::NEG_INFINITY }, t);
            }
        });
        rank_desc(&mut util);
        // Descending, so the tiles without capacity are last.
        let n = util.partition_point(|v| v.0.is_finite());
        if n == 0 {
            return LayerUse {
                tiles: 0,
                p95: 0.0,
                peak: 0.0,
            };
        }
        LayerUse {
            tiles: n,
            p95: util[n - (n * 95).div_ceil(100)].0,
            peak: util[0].0,
        }
    }

    /// The use of `tile` over all layers: `scale` times the demand `v` of the tile (summed
    /// over layers, with `demand_frac` fractional bits) over its free track length on `basis`.
    /// The operations are `scale * (v * 2^f) / (c * 2^g)` in `f64`, the order of the placement
    /// passes, so the bits do not change. The caller checks that the tile has capacity.
    #[must_use]
    pub fn use_scaled(
        &self,
        (demand_frac, basis): (u32, Basis),
        v: u64,
        tile: Tile,
        scale: f64,
    ) -> f64 {
        let up = f64::from(1_u32 << self.frac_bits());
        let down = f64::from(1_u32 << demand_frac);
        #[allow(clippy::cast_precision_loss, reason = "a length below 2^53")]
        let (d, c) = (v as f64, self.length_on(basis, tile) as f64);
        scale * (d * up) / (c * down)
    }

    /// [`ResourceModel::use_scaled`] with scale 1: the use of `tile` summed over the layers of
    /// `d`.
    #[must_use]
    pub fn use_summed(&self, d: &dyn DemandView, tile: Tile) -> f64 {
        let v: u64 = (0..d.layers()).map(|l| d.get(l, tile)).sum();
        self.use_scaled((d.frac_bits(), d.basis()), v, tile, 1.0)
    }

    /// The model on a grid `fx` by `fy` times coarser: tile capacity, nominal capacity and usable
    /// capacity merged; the edge capacity is derived again on the coarse grid.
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
            Capacity::Layered { tile, .. } => Capacity::Layered {
                tile: Arc::new(tile.coarsen(fx, fy)),
                edge: OnceLock::new(),
            },
            Capacity::Summed(v, f) => Capacity::Summed(coarsen_sum(&self.grid, v, fx, fy), *f),
        };
        Ok(ResourceModel {
            grid: self.grid.coarsen(fx, fy),
            cap,
            nominal: self
                .nominal
                .as_ref()
                .map(|n| coarsen_sum(&self.grid, n, fx, fy)),
            unreserved: self
                .unreserved
                .as_ref()
                .map(|n| coarsen_sum(&self.grid, n, fx, fy)),
            usable: self.usable,
        })
    }

    /// The bytes held by the arrays of the model: the edge capacity counts once it is derived.
    #[must_use]
    pub fn bytes(&self) -> usize {
        let cap = match &self.cap {
            Capacity::Layered { tile, edge } => {
                let one = |c: &CapacityMap| -> usize {
                    c.layers().iter().map(|l| 4 * l.tracks.len()).sum()
                };
                one(tile) + edge.get().map_or(0, |e| one(e))
            }
            Capacity::Summed(v, _) => 8 * v.len(),
        };
        cap + self.nominal.as_ref().map_or(0, |n| 8 * n.len())
            + self.unreserved.as_ref().map_or(0, |n| 8 * n.len())
    }

    /// A digest of what the model holds: the grid edges, the free tracks, the share of
    /// blockages and the usable capacity, in canonical bytes. It stands for the declared input
    /// files of the model in the key of an analysis.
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
            Capacity::Layered { tile, .. } => {
                h.update(&[1]);
                h.update(&(tile.layers().len() as u64).to_le_bytes());
                for l in tile.layers() {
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
        if let Some(n) = &self.unreserved {
            h.update(&[5]);
            for x in n {
                h.update(&x.to_le_bytes());
            }
        }
        if let Some(u) = self.usable {
            h.update(&[4]);
            // `-0.0` and `0.0` are one value.
            h.update(&(u + 0.0).to_bits().to_le_bytes());
        }
        *h.finalize().as_bytes()
    }
}
