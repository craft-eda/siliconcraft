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

use craft_api::diag::Diagnostic;
use craft_core::geom::Rect;
use craft_core::id::{LayerId, LibCellId, PinId};
use craft_db::Design;
use craft_db::library::model::{LayerKind, PinUse};
use craft_db::tables::MasterRef;
use craft_kernel::{Job, for_chunks_mut};

use crate::TileGrid;
use crate::capacity::{CapacityMap, LayerInput};
use crate::codes::NO_TILE_AREA;
use crate::congestion::PlacedView;
use crate::layers::{Blockers, CellObs, RoutingLayer, blockers, routing_layers, static_blockers};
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
    /// The blocking shapes of each layer, pads included, as a count.
    pub shapes: Vec<usize>,
    /// The free track length of each tile over all layers before the reserve is taken out
    /// (blockers out, the pins charged, merged): what the blockage of a tile is measured on, so
    /// that the reserve does not count as blocked.
    pub unreserved: Vec<i64>,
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
    /// `reserve_layers` names the layer the pin accesses land on, which takes no reserve.
    ReserveOnAccessLayer(String),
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
/// The part of the usable capacity that does not depend on the placement: the routing layers,
/// the free tracks of the fine grid without the pin charge, and which pins of the design are
/// the cell pins that a pin access starts from. [`UsableBase::at`] takes a placement and gives
/// the capacity of it, so a loop that moves the cells builds the blockers once.
///
/// Memory: the fine capacity map (`4 L T` bytes) and one byte per pin row.
#[derive(Debug)]
pub struct UsableBase {
    layers: Vec<RoutingLayer>,
    fine: CapacityMap,
    /// The access layer and, per pin row, whether it is a cell pin on the pin layer.
    access: Option<(usize, Vec<bool>)>,
    shapes: Vec<usize>,
    /// The blockages and the special wiring per layer, and the pads of the special vias: what
    /// does not move with the cells.
    fixed: Vec<Vec<Rect>>,
    pads: Vec<Vec<Rect>>,
    /// The special wiring alone, per layer.
    wires: Vec<Vec<Rect>>,
    /// The obstructions of the library cells, put where a placement has the cells.
    cells: CellObs,
    params: ReserveParams,
    coarsen: i64,
}

impl UsableBase {
    /// The routing layers from the lowest to the highest.
    #[must_use]
    pub fn layers(&self) -> &[RoutingLayer] {
        &self.layers
    }

    /// The track length of each tile before any blockage, merged like the capacity, in DBU with
    /// `TRACK_FRAC_BITS` fractional bits (the nominal capacity of a `ResourceModel`).
    ///
    /// # Errors
    /// The errors of the capacity build.
    pub fn nominal(&self) -> Result<Vec<i64>, Diagnostic> {
        Ok(self.nominal_map()?.lengths())
    }

    /// The capacity of every layer before any blockage, merged like the capacity: the tracks of
    /// each tile.
    ///
    /// # Errors
    /// The errors of the capacity build.
    pub fn nominal_map(&self) -> Result<CapacityMap, Diagnostic> {
        let open: Vec<LayerInput<'_>> = self
            .layers
            .iter()
            .map(|l| LayerInput {
                id: l.id,
                tracks: &l.tracks,
                shapes: &[],
                pads: &[],
            })
            .collect();
        let mut open = CapacityMap::build(self.fine.grid(), &open)?;
        let factor = usize::try_from(self.coarsen).unwrap_or(1);
        if factor > 1 {
            open = open.coarsen(factor, factor);
        }
        Ok(open)
    }

    /// The capacity of every layer with only the special wiring taken out, merged like the
    /// capacity: the metal that the extraction sees as neighbours and as context (it paints
    /// wires only: no blockage, via pad, obstruction or pin).
    ///
    /// # Errors
    /// The errors of the capacity build.
    pub fn wiring_map(&self) -> Result<CapacityMap, Diagnostic> {
        let inputs: Vec<LayerInput<'_>> = self
            .layers
            .iter()
            .zip(&self.wires)
            .map(|(l, s)| LayerInput {
                id: l.id,
                tracks: &l.tracks,
                shapes: s,
                pads: &[],
            })
            .collect();
        let mut map = CapacityMap::build(self.fine.grid(), &inputs)?;
        let factor = usize::try_from(self.coarsen).unwrap_or(1);
        if factor > 1 {
            map = map.coarsen(factor, factor);
        }
        Ok(map)
    }

    /// The tile grid of the capacities it gives (the fine grid merged by the coarsening factor).
    #[must_use]
    pub fn grid(&self) -> TileGrid {
        let g = self.fine.grid();
        let factor = usize::try_from(self.coarsen).unwrap_or(1);
        if factor > 1 {
            g.coarsen(factor, factor)
        } else {
            g.clone()
        }
    }

    /// The usable capacity of the placement `view`: the pin charge counted on it, merged, the
    /// reserve applied, reporting through `emit`. Equal, bit for bit, to [`usable_capacity`] of
    /// the same design and placement.
    ///
    /// # Errors
    /// The errors of the reserve.
    pub fn at(
        &self,
        view: &dyn PlacedView,
        emit: &mut dyn FnMut(Item),
    ) -> Result<Capacity, UsableError> {
        // The obstructions of the cells are where the view has the cells; a view that does not
        // say keeps the cells where the design has them (`fine`).
        let mut places = Vec::new();
        let (mut cap, shapes) = if view.instance_places(&mut places) {
            let obs = self.cells.shapes(&places)?;
            let all: Vec<Vec<Rect>> = self
                .fixed
                .iter()
                .zip(obs)
                .map(|(f, o)| f.iter().copied().chain(o).collect())
                .collect();
            let inputs: Vec<LayerInput<'_>> = self
                .layers
                .iter()
                .zip(all.iter().zip(&self.pads))
                .map(|(l, (s, p))| LayerInput {
                    id: l.id,
                    tracks: &l.tracks,
                    shapes: s,
                    pads: p,
                })
                .collect();
            let counts = all
                .iter()
                .zip(&self.pads)
                .map(|(s, p)| s.len() + p.len())
                .collect();
            (CapacityMap::build(self.fine.grid(), &inputs)?, counts)
        } else {
            (self.fine.clone(), self.shapes.clone())
        };
        let access = self.access.as_ref();
        // The pins are charged on the fine grid, where a pin is one tile's share; the merge of
        // tiles then adds the shares up, so the coarse capacity does not depend on the factor.
        if let Some((a, on_pin_layer)) = access {
            let cell_pin = |pin: PinId| on_pin_layer.get(pin.index()).copied().unwrap_or(false);
            let pins = pin_counts(cap.grid(), view, Some(&cell_pin))?;
            cap.charge(*a, &pins, PIN_ACCESS_UNIT);
        }
        let factor = usize::try_from(self.coarsen).unwrap_or(1);
        if factor > 1 {
            cap = cap.coarsen(factor, factor);
        }
        let unreserved = cap.lengths();
        apply_reserve(
            &self.params,
            &self.layers,
            access.map(|(a, _)| *a),
            view,
            &mut cap,
            emit,
        )?;
        Ok(Capacity {
            layers: self.layers.clone(),
            cap,
            shapes,
            unreserved,
        })
    }
}

/// The part of the usable capacity of the snapshot `design` that does not depend on the
/// placement ([`UsableBase`]), reporting the layers and the blockers through `emit`.
///
/// # Errors
/// The errors of the die, the grid, the layers and the capacity.
pub fn usable_base(
    d: &Design,
    dbu_per_um: u32,
    p: &UsableParams<'_>,
    job: &Job,
    emit: &mut dyn FnMut(Item),
) -> Result<UsableBase, UsableError> {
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
    let cap = CapacityMap::build(&fine, &inputs)?;
    job.charge((fine.len() * layers.len()) as u64)?;
    let fixed = static_blockers(d, &libs, &ids)?;
    let wires = crate::layers::special_wires(d, &libs, &ids)?;
    let cells = CellObs::new(d, &libs, &ids);
    let access =
        access_layer(&libs, &layers).map(|(pin_layer, a)| (a, cell_pins_on(d, &libs, pin_layer)));
    let counts = shapes
        .iter()
        .zip(&pads)
        .map(|(s, p)| s.len() + p.len())
        .collect();
    Ok(UsableBase {
        layers,
        fine: cap,
        access,
        shapes: counts,
        fixed: fixed.shapes,
        pads: fixed.pads,
        wires,
        cells,
        params: p.reserve.clone(),
        coarsen: p.coarsen,
    })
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
    usable_base(d, dbu_per_um, p, job, emit)?.at(view, emit)
}

/// The layer a pin access lands on: the routing layer above the pin layer (the lowest routing
/// layer of the library), when it is a layer of the step. Gives the pin layer and the index of
/// the access layer in `layers`.
fn access_layer(libs: &craft_db::LibSet, layers: &[RoutingLayer]) -> Option<(LayerId, usize)> {
    let mut routing = libs
        .layers()
        .iter()
        .enumerate()
        .filter(|(_, l)| l.kind == LayerKind::Routing);
    let (pin, _) = routing.next()?;
    let (upper, _) = routing.next()?;
    let a = layers.iter().position(|l| l.id.index() == upper)?;
    #[allow(clippy::cast_possible_truncation, reason = "a layer of the library")]
    Some((LayerId::new(pin as u32), a))
}

/// For each pin row of the design, whether it is a pin of a library cell (not a supply pin) with a shape on
/// `layer`: the pins that a pin access starts from. Ports, pins of modules and pins of cells
/// on other layers are false. One parallel pass over the pins; 1 byte per pin.
#[must_use]
pub fn cell_pins_on(d: &Design, libs: &craft_db::LibSet, layer: LayerId) -> Vec<bool> {
    // Per cell, the sorted names of its pins on the layer.
    let mut on: Vec<Vec<&str>> = Vec::new();
    for c in 0..libs.cell_count() {
        let mut names: Vec<&str> = libs
            .master(LibCellId::new(c))
            .pins
            .iter()
            .filter(|mp| {
                !matches!(mp.use_, PinUse::Power | PinUse::Ground)
                    && mp.shapes.iter().any(|s| s.layer == layer)
            })
            .map(|mp| mp.name.as_str())
            .collect();
        names.sort_unstable();
        on.push(names);
    }
    let mut out = vec![false; d.pins.len() as usize];
    for_chunks_mut(&mut out, craft_kernel::GRAIN, |start, chunk| {
        for (k, v) in chunk.iter_mut().enumerate() {
            #[allow(clippy::cast_possible_truncation, reason = "a row of the table")]
            let r = (start + k) as u32;
            if !*d.pins.alive.get(r) {
                continue;
            }
            let inst = d.pins.inst.get(r).raw();
            let MasterRef::LibCell(cell) = *d.insts.master.get(inst) else {
                continue;
            };
            let port: &str = d.names.get(d.pins.port.get(r).raw());
            *v = on[cell.index()].binary_search(&port).is_ok();
        }
    });
    out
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
        // A reserve asked for by name on this layer is not applied: say so.
        if on[a] && !params.layers.is_empty() {
            emit(Item::ReserveOnAccessLayer(layers[a].name.clone()));
        }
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
