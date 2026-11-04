//! Renderer-local view of one complete charged viewport tile. Geometry stays borrowed.
use crate::Rect;
use kurbo::{Line, ParamCurveNearest, Point};
use sc_view::{
    ObjectId, ObjectKind, ObjectRef, ViewKey,
    cache::ReplyHandle,
    client::TileReply,
    request::LayerKind,
    response::{QueryResult, TileMetadata},
    tile::{RecordValue, TileRecord},
};
use std::collections::BTreeSet;

pub(crate) const LAYERS: [LayerKind; LayerKind::COUNT] = [
    LayerKind::Die,
    LayerKind::Core,
    LayerKind::Rows,
    LayerKind::Instances,
    LayerKind::CellObstructions,
    LayerKind::Blockages,
    LayerKind::Routes,
    LayerKind::Pins,
    LayerKind::PowerPins,
    LayerKind::Vias,
    LayerKind::LogicalConnections,
    LayerKind::Density,
    LayerKind::Labels,
];
const fn paint_rank(layer: LayerKind) -> usize {
    match layer {
        LayerKind::Die => 0,
        LayerKind::Core => 1,
        LayerKind::Rows => 2,
        LayerKind::Instances => 3,
        LayerKind::CellObstructions => 4,
        LayerKind::Blockages => 5,
        LayerKind::Routes => 6,
        LayerKind::Pins => 7,
        LayerKind::PowerPins => 8,
        LayerKind::Vias => 9,
        LayerKind::LogicalConnections => 10,
        LayerKind::Density => 11,
        LayerKind::Labels => 12,
    }
}

/// Visibility choices share their admitted backing across transient renderer copies.
#[derive(Clone, Debug)]
pub struct SceneVisibility {
    visible: [bool; LayerKind::COUNT],
    pub port_pins: bool,
    pub cell_pins: bool,
    technology: Option<std::sync::Arc<TechnologyVisibility>>,
}
#[derive(Debug)]
struct TechnologyVisibility {
    key: ViewKey,
    hidden: Vec<u32>,
    catalog: Option<ReplyHandle<QueryResult<TileMetadata>>>,
    _credit: Option<sc_view::client::CallerCredit>,
}
impl Default for SceneVisibility {
    fn default() -> Self {
        Self {
            visible: [
                true, true, true, true, true, true, false, true, false, true, true, true, true,
            ],
            port_pins: true,
            cell_pins: true,
            technology: None,
        }
    }
}
impl SceneVisibility {
    #[must_use]
    pub const fn show(&self, layer: LayerKind) -> bool {
        self.visible[layer.tag() as usize - 1]
    }
    pub fn set(&mut self, layer: LayerKind, visible: bool) {
        self.visible[layer.tag() as usize - 1] = visible;
    }
    /// Allocate only after the caller has admitted this capacity and owner.
    pub fn set_technology_scope(
        &mut self,
        key: ViewKey,
        catalog: ReplyHandle<QueryResult<TileMetadata>>,
        credit: sc_view::client::CallerCredit,
    ) -> bool {
        let count = catalog.data.technology_layers.len();
        let mut hidden = Vec::new();
        if hidden.try_reserve_exact(count).is_err() || hidden.capacity() != count {
            return false;
        }
        // Apply device-layer presentation defaults only when a new source scope
        // is installed. Theme changes and arriving tiles preserve user choices.
        hidden.extend(catalog.data.technology_layers.iter().filter_map(|layer| {
            matches!(
                layer.kind,
                sc_view::response::TechnologyLayerKind::Masterslice
                    | sc_view::response::TechnologyLayerKind::Implant
            )
            .then_some(layer.id)
        }));
        self.technology = Some(std::sync::Arc::new(TechnologyVisibility {
            key,
            hidden,
            catalog: Some(catalog),
            _credit: Some(credit),
        }));
        true
    }
    pub fn clear_technology_scope(&mut self) {
        self.technology = None;
    }
    #[must_use]
    pub fn technology_storage_bytes(count: usize) -> Option<u64> {
        let bytes = count
            .checked_mul(std::mem::size_of::<u32>())?
            .checked_add(std::mem::size_of::<TechnologyVisibility>())?
            .checked_add(2 * std::mem::size_of::<usize>())?;
        u64::try_from(bytes).ok()
    }
    #[cfg(test)]
    pub(crate) fn test_technology_scope(&mut self, key: ViewKey, count: usize) {
        self.technology = Some(std::sync::Arc::new(TechnologyVisibility {
            key,
            hidden: Vec::with_capacity(count),
            catalog: None,
            _credit: None,
        }));
    }
    #[cfg(test)]
    pub(crate) fn test_technology_catalog(
        &mut self,
        key: ViewKey,
        catalog: ReplyHandle<QueryResult<TileMetadata>>,
    ) {
        self.technology = Some(std::sync::Arc::new(TechnologyVisibility {
            key,
            hidden: Vec::with_capacity(catalog.data.technology_layers.len()),
            catalog: Some(catalog),
            _credit: None,
        }));
    }
    #[must_use]
    pub fn technology_scope(&self) -> Option<ViewKey> {
        self.technology.as_ref().map(|state| state.key)
    }
    #[must_use]
    pub fn show_technology(&self, id: u32) -> bool {
        self.technology.as_ref().is_none_or(|state| {
            state.catalog.as_ref().is_none_or(|catalog| {
                catalog
                    .data
                    .technology_layers
                    .binary_search_by_key(&id, |layer| layer.id)
                    .is_ok()
            }) && state.hidden.binary_search(&id).is_err()
        })
    }
    #[must_use]
    pub fn any_hidden_technology(&self) -> bool {
        self.technology
            .as_ref()
            .is_some_and(|state| !state.hidden.is_empty())
    }
    /// Returns false if the preadmitted capacity or unique owner is unavailable.
    pub fn set_technology(&mut self, id: u32, visible: bool) -> bool {
        let Some(state) = self.technology.as_mut().and_then(std::sync::Arc::get_mut) else {
            return false;
        };
        match state.hidden.binary_search(&id) {
            Ok(index) if visible => {
                state.hidden.remove(index);
            }
            Err(index) if !visible => {
                if state.hidden.len() == state.hidden.capacity() {
                    return false;
                }
                state.hidden.insert(index, id);
            }
            _ => {}
        }
        true
    }
    pub(crate) fn show_source(&self, layer: LayerKind, source: Option<ObjectId>) -> bool {
        self.show(layer)
            && (layer != LayerKind::Pins
                || match source.map(|object| object.kind) {
                    Some(ObjectKind::IoPin) => self.port_pins,
                    Some(ObjectKind::Pin) => self.cell_pins,
                    _ => self.port_pins || self.cell_pins,
                })
    }
    pub(crate) fn show_record(&self, record: &TileRecord) -> bool {
        self.show_source(record.layer, record.object)
            && match record.value {
                RecordValue::ViaRectangle { cut_layer, .. } => self.show_technology(cut_layer),
                _ => true,
            }
            && record.technology_layer().is_none_or(|id| {
                self.technology
                    .as_ref()
                    .is_none_or(|state| state.hidden.binary_search(&id).is_err())
            })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RecordError {
    ReversedOrEmptyBounds,
    LayerValueMismatch,
    InvalidLabel,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SceneError {
    WrongKey { expected: ViewKey, actual: ViewKey },
    WrongTile { metadata: u64, geometry: u64 },
    InvalidRecord { index: usize, reason: RecordError },
    InconsistentTechnologyCatalog,
    InvalidCoverRegion { index: usize },
    OverlappingCoverRegions { first: usize, second: usize },
}
impl std::fmt::Display for SceneError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::WrongKey { .. } => f.write_str("tile does not belong to the displayed view"),
            Self::WrongTile { .. } => f.write_str("tile identity does not match metadata"),
            Self::InvalidRecord { index, reason } => {
                write!(f, "tile record {index} is invalid: {reason:?}")
            }
            Self::InconsistentTechnologyCatalog => {
                f.write_str("technology catalog differs within a view")
            }
            Self::InvalidCoverRegion { index } => {
                write!(f, "cover region {index} has invalid bounds")
            }
            Self::OverlappingCoverRegions { first, second } => {
                write!(f, "cover regions {first} and {second} overlap")
            }
        }
    }
}
impl std::error::Error for SceneError {}

/// Owns existing response credit. There is no second geometry or label cache.
#[derive(Clone, Debug)]
pub struct Scene {
    reply: ReplyHandle<TileReply>,
    bounds: Option<Rect>,
    density_unsupported: bool,
    layer_sorted: bool,
}
/// Opaque restoration data for a scene temporarily held by a tile transaction.
pub struct SceneRestore {
    owner: SceneOwnerId,
    bounds: Option<Rect>,
    density_unsupported: bool,
    layer_sorted: bool,
}
/// Scoped identity of an immutable tile owner; this is not a persistent object ID.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SceneOwnerId(usize);
impl SceneRestore {
    /// Restore the exact scene around its original tile owner without allocation.
    ///
    /// # Errors
    /// Returns the unchanged parts if a different tile owner is supplied.
    pub fn restore(
        self,
        reply: ReplyHandle<TileReply>,
    ) -> Result<Scene, (Self, ReplyHandle<TileReply>)> {
        if SceneOwnerId(std::ptr::from_ref(&*reply).addr()) != self.owner {
            return Err((self, reply));
        }
        Ok(Scene {
            reply,
            bounds: self.bounds,
            density_unsupported: self.density_unsupported,
            layer_sorted: self.layer_sorted,
        })
    }
}
impl Scene {
    /// Identity used only to group aliases during one settlement transaction.
    #[must_use]
    pub fn owner_id(&self) -> SceneOwnerId {
        SceneOwnerId(std::ptr::from_ref(&*self.reply).addr())
    }
    /// Move the tile owner out while retaining infallible restoration data.
    #[must_use]
    pub fn into_retirement(self) -> (ReplyHandle<TileReply>, SceneRestore) {
        let owner = self.owner_id();
        (
            self.reply,
            SceneRestore {
                owner,
                bounds: self.bounds,
                density_unsupported: self.density_unsupported,
                layer_sorted: self.layer_sorted,
            },
        )
    }
    /// Detail level of the source tile backing this scene.
    #[must_use]
    pub fn lod(&self) -> u8 {
        self.reply.tile.lod
    }
    /// The independently owned query metadata backing this scene.
    #[must_use]
    pub fn metadata_handle(&self) -> &ReplyHandle<QueryResult<TileMetadata>> {
        &self.reply.metadata
    }
    /// Exclusive access for proving ownership before evicting this scene.
    pub fn tile_handle_mut(&mut self) -> &mut ReplyHandle<TileReply> {
        &mut self.reply
    }
    /// Accept one complete correlated tile for the expected displayed key.
    /// Rectangles are already oriented world DBU and are not transformed again.
    ///
    /// # Errors
    /// Rejects mismatched identities, invalid bounds and inconsistent layer/value pairs.
    pub fn from_tile(expected: ViewKey, reply: ReplyHandle<TileReply>) -> Result<Self, SceneError> {
        for actual in [reply.tile.key, reply.metadata.key] {
            if actual != expected {
                return Err(SceneError::WrongKey { expected, actual });
            }
        }
        if reply.tile.tile_id != reply.metadata.data.tile_id {
            return Err(SceneError::WrongTile {
                metadata: reply.metadata.data.tile_id,
                geometry: reply.tile.tile_id,
            });
        }
        let mut bounds: Option<Rect> = None;
        let mut density_unsupported = false;
        let mut layer_sorted = true;
        let mut previous_layer = None;
        for (index, record) in reply.tile.records.iter().enumerate() {
            let rank = paint_rank(record.layer);
            layer_sorted &= previous_layer.is_none_or(|previous| previous <= rank);
            previous_layer = Some(rank);
            let invalid = |reason| SceneError::InvalidRecord { index, reason };
            let matched = match record.value {
                RecordValue::ViaRectangle { .. } => {
                    record.layer == LayerKind::Vias && record.object.is_none()
                }
                RecordValue::Rectangle | RecordValue::LayerRectangle(_) => matches!(
                    record.layer,
                    LayerKind::Die
                        | LayerKind::Core
                        | LayerKind::Rows
                        | LayerKind::Instances
                        | LayerKind::Pins
                        | LayerKind::Blockages
                        | LayerKind::Routes
                        | LayerKind::Vias
                        | LayerKind::PowerPins
                        | LayerKind::CellObstructions
                ),
                RecordValue::LogicalSegment => record.layer == LayerKind::LogicalConnections,
                RecordValue::Label(offset) => {
                    if label_at(&reply.tile.label_pool, offset).is_none() {
                        return Err(invalid(RecordError::InvalidLabel));
                    }
                    record.layer == LayerKind::Labels
                }
                RecordValue::Density(_) => record.layer == LayerKind::Density,
            };
            if !matched {
                return Err(invalid(RecordError::LayerValueMismatch));
            }
            if matches!(record.value, RecordValue::Density(_)) {
                density_unsupported = true;
                continue;
            }
            let [x0, y0, x1, y1] = record.coordinates;
            if !matches!(record.value, RecordValue::LogicalSegment) && (x0 >= x1 || y0 >= y1) {
                return Err(invalid(RecordError::ReversedOrEmptyBounds));
            }
            let rect = record_bounds(record);
            bounds = Some(bounds.map_or(rect, |previous| union(previous, rect)));
        }
        Ok(Self {
            reply,
            bounds,
            density_unsupported,
            layer_sorted,
        })
    }
    #[must_use]
    pub fn key(&self) -> ViewKey {
        self.reply.tile.key
    }
    /// Returned viewport geometry bounds, not an inferred full design or core.
    #[must_use]
    pub const fn bounds(&self) -> Option<Rect> {
        self.bounds
    }
    #[must_use]
    pub fn metadata(&self) -> &QueryResult<TileMetadata> {
        &self.reply.metadata
    }
    #[must_use]
    pub fn records(&self) -> &[TileRecord] {
        &self.reply.tile.records
    }
    pub fn unsupported_layers(&self) -> impl Iterator<Item = LayerKind> {
        self.density_unsupported
            .then_some(LayerKind::Density)
            .into_iter()
    }
    /// A pool entry at its canonical byte offset. No string is copied.
    #[must_use]
    pub fn label(&self, offset: u32) -> Option<&str> {
        let mut pos = 0_usize;
        let target = usize::try_from(offset).ok()?;
        let pool = &self.reply.tile.label_pool;
        while pos < target {
            let len = pool.get(pos..pos.checked_add(2)?)?;
            pos = pos.checked_add(2 + usize::from(u16::from_le_bytes([len[0], len[1]])))?;
        }
        if pos != target {
            return None;
        }
        label_at(pool, offset)
    }
    pub(crate) fn record_label(&self, record: &TileRecord) -> Option<&str> {
        let RecordValue::Label(offset) = record.value else {
            return None;
        };
        label_at(&self.reply.tile.label_pool, offset)
    }
    /// Fixed layer order, then unchanged canonical source record order within each layer.
    pub fn paint_records(&self) -> impl DoubleEndedIterator<Item = &TileRecord> {
        self.layer_sorted
            .then_some(self.records())
            .into_iter()
            .flatten()
            .chain(
                (!self.layer_sorted)
                    .then_some(LAYERS)
                    .into_iter()
                    .flatten()
                    .flat_map(|layer| {
                        self.records()
                            .iter()
                            .filter(move |record| record.layer == layer)
                    }),
            )
    }
    #[must_use]
    pub fn pick(
        &self,
        point: [f64; 2],
        tolerance: f64,
        visible: &SceneVisibility,
    ) -> Option<ObjectRef> {
        if !point.iter().all(|v| v.is_finite()) || !tolerance.is_finite() || tolerance < 0.0 {
            return None;
        }
        let (record, object) = self.paint_records().rev().find_map(|record| {
            let object = record.object?;
            if !visible.show_record(record)
                || matches!(
                    record.value,
                    RecordValue::Density(_) | RecordValue::Label(_)
                )
            {
                return None;
            }
            let contains = if matches!(record.value, RecordValue::LogicalSegment) {
                segment_distance(record.coordinates, point) <= tolerance
            } else {
                record_bounds(record).contains(point)
            };
            contains.then_some((record, object))
        })?;
        // Only a physical cell-pin winner permits one extra bounded scan.
        // This is geometric preference, not inferred pin ownership.
        let object = if record.layer == LayerKind::Pins
            && record.value.is_rectangle()
            && object.kind == ObjectKind::Pin
            && visible.show(LayerKind::Instances)
        {
            self.records()
                .iter()
                .rev()
                .find_map(|candidate| {
                    let cell = candidate.object?;
                    (candidate.layer == LayerKind::Instances
                        && candidate.value.is_rectangle()
                        && cell.kind == ObjectKind::Instance
                        && record_bounds(candidate).contains(point))
                    .then_some(cell)
                })
                .unwrap_or(object)
        } else {
            object
        };
        Some(ObjectRef {
            key: self.key(),
            object,
        })
    }
    /// Intersect visible exact Instance bodies in paint order, once per source identity.
    #[must_use]
    pub fn pick_many(&self, area: Rect, visible: &SceneVisibility) -> Vec<ObjectRef> {
        if ![
            area.x,
            area.y,
            area.width,
            area.height,
            area.x + area.width,
            area.y + area.height,
        ]
        .iter()
        .all(|v| v.is_finite())
            || area.width <= 0.0
            || area.height <= 0.0
        {
            return Vec::new();
        }
        let mut seen = BTreeSet::new();
        self.paint_records()
            .filter_map(|record| {
                let object = record.object?;
                if record.layer != LayerKind::Instances
                    || !record.value.is_rectangle()
                    || object.kind != ObjectKind::Instance
                    || !visible.show_record(record)
                {
                    return None;
                }
                let intersects = record_bounds(record).intersects(area);
                (intersects && seen.insert(object)).then_some(ObjectRef {
                    key: self.key(),
                    object,
                })
            })
            .collect()
    }
}
fn label_at(pool: &[u8], offset: u32) -> Option<&str> {
    let start = usize::try_from(offset).ok()?;
    let bytes = pool.get(start..start.checked_add(2)?)?;
    let len = usize::from(u16::from_le_bytes([bytes[0], bytes[1]]));
    std::str::from_utf8(pool.get(start.checked_add(2)?..start.checked_add(2)?.checked_add(len)?)?)
        .ok()
}
pub(crate) fn record_bounds(record: &TileRecord) -> Rect {
    let [x0, y0, x1, y1] = record.coordinates.map(f64::from);
    Rect {
        x: x0.min(x1),
        y: y0.min(y1),
        width: (x1 - x0).abs(),
        height: (y1 - y0).abs(),
    }
}
fn union(a: Rect, b: Rect) -> Rect {
    let x = a.x.min(b.x);
    let y = a.y.min(b.y);
    Rect {
        x,
        y,
        width: (a.x + a.width).max(b.x + b.width) - x,
        height: (a.y + a.height).max(b.y + b.height) - y,
    }
}
pub(crate) fn segment_distance(coordinates: [i32; 4], p: [f64; 2]) -> f64 {
    let [x0, y0, x1, y1] = coordinates.map(f64::from);
    Line::new((x0, y0), (x1, y1))
        .nearest(Point::new(p[0], p[1]), 0.0)
        .distance_sq
        .sqrt()
}
pub(crate) fn segment_intersects(coordinates: [i32; 4], area: Rect) -> bool {
    let [x0, y0, x1, y1] = coordinates.map(f64::from);
    let mut lo: f64 = 0.0;
    let mut hi: f64 = 1.0;
    for (origin, delta, min, max) in [
        (x0, x1 - x0, area.x, area.x + area.width),
        (y0, y1 - y0, area.y, area.y + area.height),
    ] {
        if delta == 0.0 {
            if origin < min || origin > max {
                return false;
            }
        } else {
            let a = (min - origin) / delta;
            let b = (max - origin) / delta;
            lo = lo.max(a.min(b));
            hi = hi.min(a.max(b));
            if lo > hi {
                return false;
            }
        }
    }
    true
}
