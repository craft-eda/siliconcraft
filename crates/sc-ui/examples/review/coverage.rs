//! Whole-cover evidence for the maintained native review helper.
use sc_render::{Rect, Scene};
use sc_view::{
    ObjectRef, ViewKey,
    request::LayerKind,
    tile::{RecordValue, TileRecord},
};
use serde_json::{Value, json};
use std::collections::BTreeSet;

fn intersects(record: &TileRecord, clip: Rect) -> bool {
    let [x, y, right, top] = record.coordinates.map(f64::from);
    x.min(right) <= clip.x + clip.width
        && x.max(right) >= clip.x
        && y.min(top) <= clip.y + clip.height
        && y.max(top) >= clip.y
}

type Identity<'a> = (
    LayerKind,
    Option<sc_view::ObjectId>,
    [i32; 4],
    u8,
    u32,
    Option<u32>,
    Option<&'a str>,
);

fn identity<'a>(record: &TileRecord, label: Option<&'a str>) -> Identity<'a> {
    let (kind, value) = match record.value {
        RecordValue::Rectangle => (0, 0),
        RecordValue::LogicalSegment => (1, 0),
        // Label offsets are local to a backing tile, not source identity.
        RecordValue::Label(_) => (2, 0),
        RecordValue::Density(value) => (3, value.to_bits()),
        RecordValue::LayerRectangle(layer) => (4, layer),
        RecordValue::ViaRectangle { layer, .. } => (5, layer),
    };
    (
        record.layer,
        record.object,
        record.coordinates,
        kind,
        value,
        match record.value {
            RecordValue::ViaRectangle { cut_layer, .. } => Some(cut_layer),
            _ => None,
        },
        label,
    )
}

/// Distinct visible geometry records across tile backing owners. The wire has
/// no shape ordinal, so identical source occurrences can collapse here.
pub fn records(session: &sc_ui::Session) -> Vec<TileRecord> {
    if let Some(cover) = session.review_cover() {
        cover_records(cover)
    } else {
        session
            .scene
            .as_ref()
            .map_or_else(Vec::new, |scene| scene.records().to_vec())
    }
}

// Review-only scratch is bounded by the admitted cover's record banks. It does
// not clone label pools or retain decoded wire data. The sorted identity set
// makes repeated source geometry cost O(records log records), not pairwise scans.
pub(super) fn cover_records(cover: &sc_render::SceneCover) -> Vec<TileRecord> {
    let mut seen = BTreeSet::new();
    cover
        .regions()
        .iter()
        .flat_map(|region| {
            region
                .scene
                .records()
                .iter()
                .filter(move |record| {
                    record.layer == region.layer && intersects(record, region.clip)
                })
                .map(move |record| {
                    (
                        record,
                        match record.value {
                            RecordValue::Label(offset) => region.scene.label(offset),
                            _ => None,
                        },
                    )
                })
        })
        .filter(|(record, label)| seen.insert(identity(record, *label)))
        .map(|(record, _)| record.clone())
        .collect()
}

pub fn key(session: &sc_ui::Session) -> Option<ViewKey> {
    session
        .review_cover()
        .map(sc_render::SceneCover::view_key)
        .or_else(|| session.scene.as_ref().map(Scene::key))
}

pub fn labels(session: &sc_ui::Session) -> Vec<Value> {
    let mut seen = BTreeSet::new();
    if let Some(cover) = session.review_cover() {
        cover
            .regions()
            .iter()
            .filter(|region| region.layer == LayerKind::Labels)
            .flat_map(|region| {
                region
                    .scene
                    .records()
                    .iter()
                    .filter(move |record| {
                        record.layer == region.layer && intersects(record, region.clip)
                    })
                    .filter_map(move |record| match record.value {
                        RecordValue::Label(offset) => {
                            region.scene.label(offset).map(|text| (text, record))
                        }
                        _ => None,
                    })
            })
            .filter(|(text, record)| seen.insert((*text, record.coordinates, record.object)))
            .take(20)
            .map(|(text, record)| json!({"text":text,"bounds":record.coordinates}))
            .collect()
    } else {
        session.scene.as_ref().map_or_else(Vec::new, |scene| {
            scene
                .records()
                .iter()
                .filter_map(|record| match record.value {
                    RecordValue::Label(offset) => {
                        Some(json!({"text":scene.label(offset),"bounds":record.coordinates}))
                    }
                    _ => None,
                })
                .take(20)
                .collect()
        })
    }
}

pub fn object_scene(session: &sc_ui::Session, object: ObjectRef) -> Option<&Scene> {
    if let Some(cover) = session.review_cover() {
        if cover.view_key() != object.key {
            return None;
        }
        cover
            .regions()
            .iter()
            .find(|region| {
                region.layer == LayerKind::Instances
                    && region.scene.records().iter().any(|record| {
                        record.layer == region.layer
                            && record.object == Some(object.object)
                            && intersects(record, region.clip)
                    })
            })
            .map(|region| &region.scene)
    } else {
        session
            .scene
            .as_ref()
            .filter(|scene| scene.key() == object.key)
    }
}

pub fn pick(
    session: &sc_ui::Session,
    point: [f64; 2],
    tolerance: f64,
    visibility: &sc_render::SceneVisibility,
) -> Option<ObjectRef> {
    if let Some(cover) = session.review_cover() {
        cover.pick(point, tolerance, visibility)
    } else {
        session
            .scene
            .as_ref()
            .and_then(|scene| scene.pick(point, tolerance, visibility))
    }
}

pub fn pick_many(
    session: &sc_ui::Session,
    area: Rect,
    visibility: &sc_render::SceneVisibility,
) -> Vec<ObjectRef> {
    if let Some(cover) = session.review_cover() {
        cover.pick_many(area, visibility)
    } else {
        session
            .scene
            .as_ref()
            .map_or_else(Vec::new, |scene| scene.pick_many(area, visibility))
    }
}

pub fn scope(session: &sc_ui::Session) -> Option<Value> {
    if let Some(coverage) = session
        .review_coverage()
        .filter(|coverage| coverage.interest_generation != 0 || session.review_cover().is_some())
    {
        let view = coverage.display;
        Some(
            json!({"connection":view.connection,"lease":view.lease,"generation":view.generation,"key":view.key,"interest_generation":coverage.interest_generation}),
        )
    } else {
        session.review_view().map(|(view, request)| json!({"connection":view.connection,"lease":view.lease,"generation":view.generation,"key":view.key,"scene_request":request}))
    }
}

pub fn evidence(session: &sc_ui::Session) -> Value {
    let regions = session.review_cover().map(|cover| cover.regions().iter().map(|region|
        json!({"layer":region.layer,"clip":[region.clip.x,region.clip.y,region.clip.width,region.clip.height],"lod":region.scene.lod(),"metadata":region.scene.metadata()})).collect::<Vec<_>>());
    let coverage = session.review_coverage().map(|c|json!({"interest_generation":c.interest_generation,"tile_requests_revision_total":c.tile_requests,"pending":c.pending,"requested":c.requested,"current_ready":c.current_ready,"settled":c.settled,"detail_complete":c.detail_complete,"resource_incomplete":c.resource_incomplete,"source_partial":c.source_partial,"work":c.work,"retained_bytes":c.retained_bytes,"resident_remaining_bytes":c.resident_remaining_bytes,"max_records_per_tile":c.max_records_per_tile,"region_capacity":c.region_capacity,"review_snapshot_record_bound":c.region_capacity.checked_mul(c.max_records_per_tile as usize)}));
    let counters = session.review_counters().map(|c|json!({"connection":c.connection,"stream_read_bytes":c.stream_read_bytes,"stream_written_bytes":c.stream_written_bytes,"tile_requests":c.tile_requests,"decoded_tiles":c.decoded_tiles,"tile_decode_ns":c.tile_decode_ns,"cover_prepare_ns":c.cover_prepare_ns,"cache_hits":c.cache_hits}));
    json!({"scope":scope(session),"coverage":coverage,"settled":session.review_view_settled(),"records":records(session).len(),"record_count_semantics":"distinct visible geometry records; identical source occurrences can collapse because the wire has no shape ordinal","tile_request_count_semantics":"coverage request count is revision-scoped; counters request count is connection-wide across promotions; both count submitted TileQuery requests, not bytes","review_counters":counters,"counter_semantics":"optional review-metrics connection totals; actual successful proxy read/write traffic includes interleaved, partial, cancelled and stale traffic, excluding OS/SSH/TLS framing; tile decode and UI preparation are wall times, not GPU time","regions":regions})
}

pub fn refusal(session: &sc_ui::Session) -> Option<&'static str> {
    session
        .review_coverage()
        .filter(|cover| cover.settled && cover.resource_incomplete)
        .map(|_| "Requested cover settled with resource-incomplete geometry")
}
