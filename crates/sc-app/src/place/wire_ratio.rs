//! Wire against routing capacity: the one definition of the capacities and the ratios that
//! `place.check`, `place.global`, `floorplan.tracks` and `route.global` print.
//!
//! The raw capacity of a layer is the track length inside the core: the tracks of its patterns
//! that lie in the core times the core length along them, which is core area over track pitch for
//! a uniform pattern. The usable capacity is the free track length of the capacity map that the
//! global router works on (`route::estimate::usable_capacity`, as the edges between `GCell`s that
//! the router counts): blockers taken out, merged by
//! `route.estimate.coarsen`, the reserve of `route.estimate.reserve_*` applied. A ratio is a
//! length over a capacity; horizontal wire is counted against horizontal layers and vertical wire
//! against vertical layers. Every sum is an integer, so the values do not depend on the thread
//! count.

use craft_api::diag::Diagnostic;
use craft_core::geom::Rect;
use sc_grid::capacity::{CapacityMap, TRACK_FRAC_BITS, TrackLayer, track_positions};
use sc_grid::layers::RoutingLayer;

use sc_route::RouteGrid;

use crate::route::estimate::Capacity;

/// The capacities of one routing layer in DBU of track length.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LayerCapacity {
    /// The layer name.
    pub name: String,
    /// True when its tracks run along x.
    pub horizontal: bool,
    /// The track length inside the core, before blockers and reserve.
    pub raw_dbu: i128,
    /// The free track length of the capacity map, with `TRACK_FRAC_BITS` fractional bits.
    pub usable_fixed: i128,
}

/// The capacities of the routing layers of a step.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Capacities {
    /// The layers, lowest first.
    pub layers: Vec<LayerCapacity>,
    /// Database units per micron.
    pub dbu_per_um: u32,
}

/// The track length of `layer` inside `core`, in DBU: the tracks in the core times the core
/// length along them.
///
/// # Errors
/// The errors of `track_positions`.
pub(crate) fn raw_dbu(core: Rect, layer: &TrackLayer) -> Result<i128, Diagnostic> {
    let (lo, hi, along) = if layer.horizontal {
        (core.lo.y, core.hi.y, core.width())
    } else {
        (core.lo.x, core.hi.x, core.height())
    };
    let tracks = track_positions(lo, hi, &layer.patterns)?.len();
    Ok(i128::try_from(tracks).unwrap_or(i128::MAX) * i128::from(along))
}

impl Capacities {
    /// The capacities of the layers of `capacity` over `core`.
    ///
    /// # Errors
    /// The errors of `track_positions`.
    pub(crate) fn of(
        capacity: &Capacity,
        core: Rect,
        dbu_per_um: u32,
    ) -> Result<Capacities, Diagnostic> {
        // The router counts the capacity of the edges between GCells, not of the GCells.
        let grid = RouteGrid::new(&capacity.cap)?;
        Capacities::from_edges(&capacity.layers, grid.cap(), core, dbu_per_um)
    }

    /// The capacities of `layers` over `core` from the capacity map of edges that the router
    /// works on (`RouteGrid::cap`).
    ///
    /// # Errors
    /// The errors of `track_positions`.
    pub(crate) fn from_edges(
        layers: &[RoutingLayer],
        edges: &CapacityMap,
        core: Rect,
        dbu_per_um: u32,
    ) -> Result<Capacities, Diagnostic> {
        let mut out = Vec::with_capacity(layers.len());
        for (l, layer) in layers.iter().enumerate() {
            out.push(LayerCapacity {
                name: layer.name.clone(),
                horizontal: layer.tracks.horizontal,
                raw_dbu: raw_dbu(core, &layer.tracks)?,
                usable_fixed: edges.free_total(l),
            });
        }
        Ok(Capacities {
            layers: out,
            dbu_per_um,
        })
    }

    fn um(&self, v: f64) -> f64 {
        v / f64::from(self.dbu_per_um)
    }

    /// The usable capacity of a layer in um.
    #[allow(clippy::cast_precision_loss, reason = "a length for reporting")]
    pub(crate) fn usable_um(&self, l: &LayerCapacity) -> f64 {
        self.um(l.usable_fixed as f64 / f64::from(1_u32 << TRACK_FRAC_BITS))
    }

    /// The raw capacity of a layer in um.
    #[allow(clippy::cast_precision_loss, reason = "a length for reporting")]
    pub(crate) fn raw_um(&self, l: &LayerCapacity) -> f64 {
        self.um(l.raw_dbu as f64)
    }

    /// The usable capacity in um of the layers in direction `horizontal`, or of all layers.
    pub(crate) fn usable_sum_um(&self, horizontal: Option<bool>) -> f64 {
        self.sum(horizontal, Self::usable_um)
    }

    /// The raw capacity in um of the layers in direction `horizontal`, or of all layers.
    pub(crate) fn raw_sum_um(&self, horizontal: Option<bool>) -> f64 {
        self.sum(horizontal, Self::raw_um)
    }

    fn sum(&self, horizontal: Option<bool>, f: impl Fn(&Self, &LayerCapacity) -> f64) -> f64 {
        self.layers
            .iter()
            .filter(|l| horizontal.is_none_or(|h| l.horizontal == h))
            .map(|l| f(self, l))
            .sum()
    }
}

/// `len / capacity`, `None` when the capacity is not above zero (a ratio of nothing is not 0).
pub(crate) fn ratio(len: f64, capacity: f64) -> Option<f64> {
    (capacity > 0.0).then(|| len / capacity)
}

/// A ratio for a message: four decimals, `n/a` without a capacity.
pub(crate) fn show(r: Option<f64>) -> String {
    r.map_or_else(|| "n/a".to_owned(), |v| format!("{v:.4}"))
}
