//! The usable capacity of a routing step: the routing layers from a lowest to a highest one, the
//! free tracks of a grid of square tiles over the die without the blockers, merged by a factor
//! and with the share that pins and local wiring will use (the reserve) taken out. On the layer
//! a pin access lands on (the routing layer above the pin layer) the pins are static demand
//! instead: half a track each in the tile that holds the pin (see [`crate::reserve`]), and that
//! layer takes no reserve.
//!
//! The builder reads the design of a snapshot, the placement through a [`PlacedView`] (only the
//! reserve with a shaped ratio does) and plain parameters; it holds no knob and raises no code
//! of a routing crate. What a caller reports (the layer notes, the pin layer, the reserve) comes
//! back through an emitter in the order it is produced ([`Item`]), and the two errors of the
//! reserve are [`UsableError`] variants a routing crate gives its own codes.
//!
//! Work: the capacity map is built per layer and tile in parallel (`CapacityMap::build`), the
//! reserve and the pin count are one parallel pass over the nets each (see [`crate::reserve`]).
//! Memory: the map, the pin count (4 bytes per tile) and the reserve's arrays (about 32 bytes
//! per tile on the shaped path).

use sc_api::diag::Diagnostic;
use sc_core::geom::Rect;
use sc_db::Design;
use sc_db::library::model::LayerKind;
use sc_kernel::Job;

use crate::TileGrid;
use crate::capacity::{CapacityMap, LayerInput};
use crate::codes::NO_TILE_AREA;
use crate::congestion::PlacedView;
use crate::layers::{Blockers, RoutingLayer, blockers, routing_layers};
use crate::reserve::{
    PIN_ACCESS_UNIT, Reserve, WIRE_FRAC_BITS, local_use, pin_counts, reserve_capacity,
    reserve_uniform,
};

/// The die of `d`.
///
/// # Errors
/// `GRD0001` without a die.
pub fn die(d: &Design) -> Result<Rect, Diagnostic> {
    d.die
        .ok_or_else(|| Diagnostic::new(NO_TILE_AREA, "the design has no die area"))
}

/// The grid of square tiles of `tile_um` microns over the die of `d`.
///
/// # Errors
/// `GRD0001` without a die, the errors of [`TileGrid::square_um`].
pub fn die_grid(d: &Design, tile_um: f64, dbu_per_um: u32) -> Result<TileGrid, Diagnostic> {
    TileGrid::square_um(die(d)?, tile_um, dbu_per_um)
}

/// The usable capacity: the routing layers of a step and the capacity map a router works on.
pub struct Capacity {
    /// The routing layers from the lowest to the highest, with their tracks.
    pub layers: Vec<RoutingLayer>,
    /// The free tracks of the grid (blockers taken out, merged, the share the reserve keeps for
    /// pins and local wiring taken out).
    pub cap: CapacityMap,
}

/// The settings of the reserve (the soft capacity of `SPRoute` 2.0).
#[derive(Clone, Debug, PartialEq)]
pub struct ReserveParams {
    /// The share kept where nothing is used.
    pub max: f64,
    /// The share kept under the heaviest local use.
    pub min: f64,
    /// The local congestion at which the share is halfway.
    pub mid: f64,
    /// The slope of the logistic ratio.
    pub slope: f64,
    /// The weight of the wire in the local congestion.
    pub rudy_weight: f64,
    /// The layers the reserve applies to, by name; empty is every layer.
    pub layers: Vec<String>,
}

/// What a capacity is built from besides the design.
#[derive(Clone, Copy, Debug)]
pub struct UsableParams<'a> {
    /// The side of a tile in microns before merging.
    pub tile_um: f64,
    /// The lowest routing layer, by name.
    pub min_layer: &'a str,
    /// The highest routing layer, by name.
    pub max_layer: &'a str,
    /// Columns and rows merged into one tile.
    pub coarsen: i64,
    /// The reserve.
    pub reserve: &'a ReserveParams,
    /// Report the layer the pins are taken on.
    pub pin_note: bool,
}

/// What the reserve did, for the note a caller makes of it.
#[derive(Clone, Debug, PartialEq)]
pub struct ReserveNote {
    /// The layers it applied to.
    pub layers: Vec<String>,
    /// The least share.
    pub min: f64,
    /// The largest share.
    pub max: f64,
    /// The congestion at the halfway share.
    pub mid: f64,
    /// The slope of the ratio.
    pub slope: f64,
    /// The pins and the DBU of wire counted on the shaped path; `None` for the same share
    /// everywhere.
    pub counts: Option<(u128, u128)>,
}

/// What a build reports, in the order it is produced.
#[derive(Clone, Debug)]
pub enum Item {
    /// A diagnostic of the layers or the blockers.
    Note(Diagnostic),
    /// The pins are taken on this layer, the lowest routing layer of the library.
    PinLayer(String),
    /// The reserve is on.
    Reserve(ReserveNote),
}

/// Why a build stopped.
#[derive(Clone, Debug)]
pub enum UsableError {
    /// An error with its code.
    Diag(Diagnostic),
    /// A layer of the reserve is not a routing layer of the step.
    ReserveLayer {
        /// The name asked for.
        want: String,
        /// The routing layers of the step.
        names: Vec<String>,
    },
    /// The least share is above the largest.
    ReserveOrder {
        /// The least share.
        min: f64,
        /// The largest share.
        max: f64,
    },
}

impl From<Diagnostic> for UsableError {
    fn from(d: Diagnostic) -> UsableError {
        UsableError::Diag(d)
    }
}

/// The usable capacity of the snapshot `design` with the placement `view` (pins in DBU,
/// `dbu_per_um` per micron), reporting through `emit`.
///
/// # Errors
/// The errors of the die, the grid, the layers and the capacity, and the two of the reserve.
pub fn usable_capacity(
    d: &Design,
    view: &dyn PlacedView,
    dbu_per_um: u32,
    p: &UsableParams<'_>,
    job: &Job,
    emit: &mut dyn FnMut(Item),
) -> Result<Capacity, UsableError> {
    let (min, max) = (p.min_layer, p.max_layer);
    let area = die(d)?;
    let Some(libs) = d.libs.clone() else {
        return Err(Diagnostic::new(
            crate::codes::NOT_A_ROUTING_LAYER,
            format!("no library is loaded, so `{min}` is not a routing layer"),
        )
        .into());
    };
    let (layers, layer_notes) = routing_layers(d, &libs, area, min, max)?;
    let fine = die_grid(d, p.tile_um, dbu_per_um)?;
    for n in layer_notes {
        emit(Item::Note(n));
    }
    if p.pin_note
        && let Some(first) = libs.layers().iter().find(|l| l.kind == LayerKind::Routing)
    {
        emit(Item::PinLayer(first.name.clone()));
    }
    let ids: Vec<_> = layers.iter().map(|l| l.id).collect();
    let Blockers {
        shapes,
        pads,
        notes: shape_notes,
    } = blockers(d, &libs, &ids)?;
    for n in shape_notes {
        emit(Item::Note(n));
    }
    job.charge(shapes.iter().chain(&pads).map(|s| s.len() as u64).sum())?;
    let inputs: Vec<LayerInput<'_>> = layers
        .iter()
        .zip(shapes.iter().zip(&pads))
        .map(|(l, (s, p))| LayerInput {
            id: l.id,
            tracks: &l.tracks,
            shapes: s,
            pads: p,
        })
        .collect();
    let mut cap = CapacityMap::build(&fine, &inputs)?;
    job.charge((fine.len() * layers.len()) as u64)?;
    let factor = usize::try_from(p.coarsen).unwrap_or(1);
    if factor > 1 {
        cap = cap.coarsen(factor, factor);
    }
    let access = access_layer(&libs, &layers);
    apply_reserve(p.reserve, &layers, access, view, &mut cap, emit)?;
    if let Some(a) = access {
        let pins = pin_counts(cap.grid(), view)?;
        cap.charge(a, &pins, PIN_ACCESS_UNIT);
    }
    Ok(Capacity { layers, cap })
}

/// The layer a pin access lands on: the routing layer above the pin layer (the lowest routing
/// layer of the library), when it is a layer of the step.
fn access_layer(libs: &sc_db::LibSet, layers: &[RoutingLayer]) -> Option<usize> {
    let upper = libs
        .layers()
        .iter()
        .filter(|l| l.kind == LayerKind::Routing)
        .nth(1)?;
    layers
        .iter()
        .position(|l| libs.layers()[l.id.index()].name == upper.name)
}

/// Takes the capacity pins and local wiring will use out of `cap`, on the grid of `cap`.
fn apply_reserve(
    params: &ReserveParams,
    layers: &[RoutingLayer],
    access: Option<usize>,
    view: &dyn PlacedView,
    cap: &mut CapacityMap,
    emit: &mut dyn FnMut(Item),
) -> Result<(), UsableError> {
    let names: Vec<&str> = layers.iter().map(|l| l.name.as_str()).collect();
    let mut on = vec![params.layers.is_empty(); layers.len()];
    for want in &params.layers {
        let Some(i) = names.iter().position(|n| n == want) else {
            return Err(UsableError::ReserveLayer {
                want: want.clone(),
                names: names.iter().map(|n| (*n).to_owned()).collect(),
            });
        };
        on[i] = true;
    }
    // The pins of the access layer are static demand (`PIN_ACCESS_UNIT` each), so the share
    // for pins and local wiring is not taken from that layer a second time.
    if let Some(a) = access {
        on[a] = false;
    }
    if params.max >= 1.0 && params.min >= 1.0 {
        return Ok(());
    }
    if params.min > params.max {
        return Err(UsableError::ReserveOrder {
            min: params.min,
            max: params.max,
        });
    }
    let r = Reserve {
        max: params.max,
        min: params.min,
        mid: params.mid,
        slope: params.slope,
        rudy_weight: params.rudy_weight,
        layers: on,
    };
    // Uniform share: no pin or wire counts, no congestion, no ratio array.
    let counts = if r.min >= r.max {
        reserve_uniform(cap, &r);
        None
    } else {
        let used = local_use(cap.grid(), view)?;
        reserve_capacity(cap, &used, &r);
        Some((
            used.pins.iter().map(|&p| u128::from(p)).sum::<u128>(),
            used.wire.iter().map(|&w| u128::from(w)).sum::<u128>() >> WIRE_FRAC_BITS,
        ))
    };
    emit(Item::Reserve(ReserveNote {
        layers: names
            .iter()
            .zip(&r.layers)
            .filter(|&(_, &o)| o)
            .map(|(n, _)| (*n).to_owned())
            .collect(),
        min: r.min,
        max: r.max,
        mid: r.mid,
        slope: r.slope,
        counts,
    }));
    Ok(())
}
