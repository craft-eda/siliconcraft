use std::{sync::Arc, time::Duration};

use sc_app::view::{
    ClientId, PublicationKind, PublishOutcome, SceneIndex, SystemClock, ViewCatalog, ViewConfig,
};
use sc_core::geom::{Point, Rect};
use sc_db::{BlockageKind, Db};
use sc_kernel::Job;
use sc_view::{
    SessionId,
    error::ErrorKind,
    limits::Limits,
    request::{LayerKind, TileQuery},
    tile::RecordValue,
};

#[global_allocator]
static ALLOC: sc_alloc_probe::Counting = sc_alloc_probe::Counting::new();

#[derive(Default)]
struct BuildClock(std::sync::atomic::AtomicU64);
impl sc_app::view::Clock for BuildClock {
    fn now(&self) -> Duration {
        Duration::from_millis(self.0.load(std::sync::atomic::Ordering::SeqCst))
    }
    fn retained_bytes(&self) -> Option<usize> {
        Some(0)
    }
}

#[allow(clippy::unwrap_used, reason = "known-valid published view fixture")]
fn build_requires_live_lease(invalidation: u8) {
    let db = placed();
    let limits = Limits::default();
    let clock = Arc::new(BuildClock::default());
    let config = ViewConfig {
        handoff_slots: 2,
        anchors: 4,
        poll_interval: Duration::from_millis(1),
    };
    let (catalog, mut publisher) = ViewCatalog::new(&limits, config, clock.clone()).unwrap();
    assert_eq!(
        publisher.try_publish(&db, SessionId([71; 16]), 1, PublicationKind::InputReset),
        PublishOutcome::Queued
    );
    catalog.synchronize();
    let lease = catalog.acquire_latest(ClientId(1)).unwrap();
    let _retained_view = catalog.get(lease.id, lease.key).unwrap();
    let budget = catalog.budget();
    let available = budget.available_bytes();
    match invalidation {
        0 => catalog.release(lease.id).unwrap(),
        1 => clock
            .0
            .store(limits.lease_idle_ms, std::sync::atomic::Ordering::SeqCst),
        _ => catalog.disconnect(ClientId(1)),
    }
    let job = Job::new(None);
    let error = SceneIndex::build(&catalog, lease.id, lease.key, &limits, &job).unwrap_err();
    assert_eq!(error.kind, ErrorKind::LeaseExpired);
    assert!(error.message.contains("lease expired"));
    assert_eq!(job.progress().done, 0);
    assert_eq!(budget.available_bytes(), available);
}

#[test]
fn new_scene_build_rejects_released_lease_with_retained_view() {
    build_requires_live_lease(0);
}

#[test]
fn new_scene_build_rejects_expired_lease_with_retained_view() {
    build_requires_live_lease(1);
}

#[test]
fn new_scene_build_rejects_disconnected_lease_with_retained_view() {
    build_requires_live_lease(2);
}

#[test]
fn new_scene_build_checks_every_key_field_before_projection() {
    let db = placed();
    let limits = Limits::default();
    let (catalog, _publisher, lease, _retained_view) = publish(&db, &limits);
    let budget = catalog.budget();
    let available = budget.available_bytes();
    for field in 0..5 {
        let mut key = lease.key;
        match field {
            0 => key.session.0[0] ^= 1,
            1 => key.design += 1,
            2 => key.generation += 1,
            3 => key.epoch += 1,
            _ => key.revision += 1,
        }
        let job = Job::new(None);
        let error = SceneIndex::build(&catalog, lease.id, key, &limits, &job).unwrap_err();
        assert_eq!(error.kind, ErrorKind::StaleView);
        assert!(error.message.contains("key"));
        assert_eq!(job.progress().done, 0);
        assert_eq!(budget.available_bytes(), available);
    }
}

fn rect(x0: i32, y0: i32, x1: i32, y1: i32) -> Rect {
    Rect::new(Point { x: x0, y: y0 }, Point { x: x1, y: y1 })
}

#[test]
fn tile_clips_geometry_and_omits_offscreen_blockages() {
    let mut db = Db::new();
    db.configure_view_accounting(100_000);
    let mut tx = db.begin();
    tx.set_die(Some(rect(0, 0, 1000, 1000))).unwrap();
    tx.add_blockage(BlockageKind::Placement, rect(10, 20, 40, 60), 0.0, None)
        .unwrap();
    tx.add_blockage(BlockageKind::Placement, rect(800, 800, 900, 900), 0.0, None)
        .unwrap();
    let _ = tx.commit("geometry");
    let limits = Limits::default();
    let config = ViewConfig {
        handoff_slots: 2,
        anchors: 4,
        poll_interval: Duration::from_millis(1),
    };
    let (catalog, mut publisher) =
        ViewCatalog::new(&limits, config, Arc::new(SystemClock::default())).unwrap();
    assert_eq!(
        publisher.try_publish(&db, SessionId([1; 16]), 1, PublicationKind::InputReset),
        PublishOutcome::Queued
    );
    catalog.synchronize();
    let lease = catalog.acquire_latest(ClientId(1)).unwrap();
    let _view = catalog.get(lease.id, lease.key).unwrap();
    let job = Job::new(None);
    let index = SceneIndex::build(&catalog, lease.id, lease.key, &limits, &job).unwrap();
    let query = TileQuery {
        bounds: sc_view::request::TileBounds::Clipped,
        lease: lease.id,
        key: lease.key,
        rect: rect(20, 30, 100, 100),
        lod: 3,
        min_area: 0,
        layers: vec![LayerKind::Die, LayerKind::Blockages],
        max_records: 16,
    };
    let result = index.tile(&catalog, &query, &limits, &job).unwrap();
    assert!(!result.metadata.truncated);
    assert_eq!(result.tile.records.len(), 2);
    assert_eq!(result.tile.records[0].coordinates, [20, 30, 100, 100]);
    assert_eq!(result.tile.records[1].coordinates, [20, 30, 40, 60]);
    assert_eq!(result.tile.records[1].object.unwrap().raw, 0);
    assert_eq!(result.tile.records[1].value, RecordValue::Rectangle);
    let mut stale = query;
    stale.key.revision = 1;
    let error = index.tile(&catalog, &stale, &limits, &job).unwrap_err();
    assert_eq!(error.kind, ErrorKind::StaleView);
    assert!(error.message.contains("key"));
}

#[test]
fn tile_signals_truncation_when_many_visible_records_exceed_the_limit() {
    let mut db = Db::new();
    db.configure_view_accounting(100_000);
    let mut tx = db.begin();
    for i in 0..20 {
        tx.add_blockage(
            BlockageKind::Placement,
            rect(i * 3, 0, i * 3 + 2, 2),
            0.0,
            None,
        )
        .unwrap();
    }
    let _ = tx.commit("blockages");
    let limits = Limits::default();
    let config = ViewConfig {
        handoff_slots: 2,
        anchors: 4,
        poll_interval: Duration::from_millis(1),
    };
    let (catalog, mut publisher) =
        ViewCatalog::new(&limits, config, Arc::new(SystemClock::default())).unwrap();
    assert_eq!(
        publisher.try_publish(&db, SessionId([4; 16]), 1, PublicationKind::InputReset),
        PublishOutcome::Queued
    );
    catalog.synchronize();
    let lease = catalog.acquire_latest(ClientId(1)).unwrap();
    let _view = catalog.get(lease.id, lease.key).unwrap();
    let job = Job::new(None);
    let index = SceneIndex::build(&catalog, lease.id, lease.key, &limits, &job).unwrap();
    let query = TileQuery {
        bounds: sc_view::request::TileBounds::Clipped,
        lease: lease.id,
        key: lease.key,
        rect: rect(0, 0, 100, 100),
        lod: 3,
        min_area: 0,
        layers: vec![LayerKind::Blockages],
        max_records: 2,
    };
    let result = index.tile(&catalog, &query, &limits, &job).unwrap();
    assert!(result.metadata.truncated);
    assert_eq!(result.tile.records.len(), 2);
    assert_eq!(result.tile.records[0].object.unwrap().raw, 0);
    assert_eq!(result.tile.records[1].object.unwrap().raw, 1);
}

#[allow(clippy::unwrap_used, reason = "known-valid library fixture")]
fn library() -> sc_db::LibSet {
    use sc_core::id::{FootprintId, LayerId, LibCellId, SiteId};
    use sc_db::{
        LibSet, LoadedLib,
        library::{
            DelayKind, Direction, Footprint, Layer, LayerKind as LibLayerKind, Library, Master,
            MasterClass, MasterPin, PinDirection, PinThresholds, PinUse, Shape, Site, SiteClass,
            Symmetry, Thresholds,
        },
    };
    let lib = Library {
        name: "test".into(),
        dbu_per_micron: 1000,
        manufacturing_grid: 1,
        delay: DelayKind::Unit { delay_ps: 1.0 },
        ref_slew: None,
        thresholds: Thresholds::default(),
        design_rules: sc_db::library::DesignRules::default(),
        source_units: None,
        inputs: vec![],
        layers: vec![Layer {
            name: "metal".into(),
            kind: LibLayerKind::Routing,
            direction: Some(Direction::Horizontal),
            pitch: Point { x: 1, y: 1 },
            offset: Point { x: 0, y: 0 },
            width: 1,
            r_kohm_per_um: None,
            c_ff_per_um: None,
            via_r_kohm: None,
        }],
        sites: vec![Site {
            name: "site".into(),
            class: SiteClass::Core,
            size: Point { x: 5, y: 10 },
            symmetry: Symmetry::default(),
        }],
        masters: vec![Master {
            name: "cell".into(),
            class: MasterClass::Core,
            size: Point { x: 5, y: 10 },
            site: Some(SiteId::new(0)),
            symmetry: Symmetry::default(),
            area_um2: None,
            dont_use: false,
            special: vec![],
            has_liberty: false,
            liberty_footprint: None,
            estimated: false,
            buses: vec![],
            pins: vec![MasterPin {
                name: "a".into(),
                direction: PinDirection::Input,
                use_: PinUse::Signal,
                cap_ff: 0.0,
                rise_cap_ff: None,
                fall_cap_ff: None,
                max_transition_ps: None,
                max_cap_ff: None,
                max_fanout: None,
                fanout_load: None,
                function: None,
                three_state: None,
                shapes: vec![Shape {
                    layer: LayerId::new(0),
                    rect: rect(1, 2, 3, 4),
                }],
                thresholds: PinThresholds::default(),
            }],
            obstructions: vec![],
            seq: None,
            arcs: vec![],
            family: None,
            footprint: FootprintId::new(0),
        }],
        families: vec![],
        route: sc_db::library::route::RouteRules {
            vias: vec![],
            via_rules: vec![],
            layers: vec![],
            ..Default::default()
        },
        footprints: vec![Footprint {
            members: vec![LibCellId::new(0)],
        }],
    };
    LibSet::from_libraries(
        "corner",
        vec![LoadedLib {
            path: "test".into(),
            digest: [1; 32],
            library: Arc::new(lib),
        }],
    )
    .unwrap()
}

#[allow(clippy::unwrap_used, reason = "known-valid placed database fixture")]
fn placed() -> Db {
    use sc_core::{geom::Orient, id::LibCellId};
    use sc_db::{MasterRef, PlaceStatus};
    let mut db = Db::new();
    db.configure_view_accounting(100_000);
    let mut tx = db.begin();
    tx.set_libs(library()).unwrap();
    let top = tx.add_module("top");
    let orientations = [
        Orient::N,
        Orient::S,
        Orient::E,
        Orient::W,
        Orient::FN,
        Orient::FS,
        Orient::FE,
        Orient::FW,
    ];
    for (i, orient) in orientations.iter().enumerate() {
        let inst = tx
            .add_inst(&format!("u{i}"), top, MasterRef::LibCell(LibCellId::new(0)))
            .unwrap();
        tx.place(
            inst,
            Point {
                x: i32::try_from(i).unwrap() * 20,
                y: 0,
            },
            *orient,
            PlaceStatus::Placed,
        )
        .unwrap();
        let _ = tx.add_pin(inst, "a").unwrap();
    }
    let _ = tx.add_row(
        "row",
        "site",
        Point { x: 0, y: 20 },
        Orient::N,
        4,
        Point { x: 5, y: 0 },
    );
    let _ = tx.commit("orientations");
    db
}

#[allow(
    clippy::unwrap_used,
    reason = "known-valid mixed geometry database fixture"
)]
fn mixed_pin_delivery(cell_pins: usize) -> Db {
    use sc_core::{geom::Orient, id::LibCellId};
    use sc_db::{MasterRef, PlaceStatus, PortDir};
    let mut db = Db::new();
    db.configure_view_accounting(100_000);
    let mut tx = db.begin();
    tx.set_libs(library()).unwrap();
    let top = tx.add_module("top");
    tx.set_top(Some(top)).unwrap();
    for i in 0..4 {
        let inst = tx
            .add_inst(&format!("u{i}"), top, MasterRef::LibCell(LibCellId::new(0)))
            .unwrap();
        tx.place(
            inst,
            Point {
                x: i32::try_from(i).unwrap() * 20,
                y: 0,
            },
            Orient::N,
            PlaceStatus::Placed,
        )
        .unwrap();
        if i < cell_pins {
            tx.add_pin(inst, "a").unwrap();
        }
    }
    let port = tx.add_port(top, "external", None, PortDir::Input).unwrap();
    let pin = tx.add_io_pin(port).unwrap();
    tx.set_io_pin_shape(pin, None, rect(-2, -1, 4, 3)).unwrap();
    tx.place_io_pin(pin, Point { x: 100, y: 20 }, Orient::N, PlaceStatus::Placed)
        .unwrap();
    let _ = tx.commit("mixed pin delivery");
    db
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one mixed source fixture compares exact cap, layer, identity and clipping outcomes"
)]
fn layer_filtering_recovers_exact_pins_before_the_shared_record_cap() {
    use sc_view::{ObjectId, ObjectKind};
    for cell_pins in [2, 4] {
        let db = mixed_pin_delivery(cell_pins);
        let limits = Limits::default();
        let (catalog, _publisher, lease, _view) = publish(&db, &limits);
        let job = Job::new(None);
        let index = SceneIndex::build(&catalog, lease.id, lease.key, &limits, &job).unwrap();
        let mut query = TileQuery {
            bounds: sc_view::request::TileBounds::Clipped,
            lease: lease.id,
            key: lease.key,
            rect: rect(0, 0, 120, 40),
            lod: 3,
            min_area: 0,
            layers: vec![
                LayerKind::Die,
                LayerKind::Core,
                LayerKind::Rows,
                LayerKind::Instances,
                LayerKind::Pins,
                LayerKind::Blockages,
                LayerKind::LogicalConnections,
                LayerKind::Labels,
                LayerKind::Density,
            ],
            max_records: 3,
        };
        let wide = index.tile(&catalog, &query, &limits, &job).unwrap();
        assert!(wide.metadata.truncated);
        assert_eq!(
            wide.tile
                .records
                .iter()
                .map(|r| r.object.unwrap())
                .collect::<Vec<_>>(),
            (0..3)
                .map(|raw| ObjectId {
                    kind: ObjectKind::Instance,
                    raw
                })
                .collect::<Vec<_>>()
        );
        query.layers.reverse();
        let permuted = index.tile(&catalog, &query, &limits, &job).unwrap();
        assert_eq!(permuted.tile, wide.tile);
        query.layers = vec![LayerKind::Pins];
        let pins = index.tile(&catalog, &query, &limits, &job).unwrap();
        assert_ne!(pins.tile.tile_id, wide.tile.tile_id);
        let expected = if cell_pins == 2 {
            vec![
                (ObjectKind::Pin, 0, [1, 2, 3, 4]),
                (ObjectKind::Pin, 1, [21, 2, 23, 4]),
                (ObjectKind::IoPin, 0, [98, 19, 104, 23]),
            ]
        } else {
            vec![
                (ObjectKind::Pin, 0, [1, 2, 3, 4]),
                (ObjectKind::Pin, 1, [21, 2, 23, 4]),
                (ObjectKind::Pin, 2, [41, 2, 43, 4]),
            ]
        };
        assert_eq!(pins.metadata.truncated, cell_pins == 4);
        assert_eq!(
            pins.tile
                .records
                .iter()
                .map(|r| {
                    let id = r.object.unwrap();
                    (id.kind, id.raw, r.coordinates)
                })
                .collect::<Vec<_>>(),
            expected
        );
        // Cell pins alone can still exclude the port pin under this same cap.
        query.rect = rect(98, 19, 104, 23);
        let narrow = index.tile(&catalog, &query, &limits, &job).unwrap();
        assert!(!narrow.metadata.truncated);
        assert_eq!(narrow.tile.key, wide.tile.key);
        assert_eq!(narrow.tile.records.len(), 1);
        assert_eq!(
            narrow.tile.records[0].object,
            Some(ObjectId {
                kind: ObjectKind::IoPin,
                raw: 0
            })
        );
        assert_eq!(narrow.tile.records[0].coordinates, [98, 19, 104, 23]);
        query.rect = rect(100, 20, 102, 22);
        let clipped = index.tile(&catalog, &query, &limits, &job).unwrap();
        assert_eq!(clipped.tile.key, narrow.tile.key);
        assert_eq!(clipped.tile.records.len(), 1);
        assert_eq!(
            clipped.tile.records[0].object,
            narrow.tile.records[0].object
        );
        assert_eq!(clipped.tile.records[0].coordinates, [100, 20, 102, 22]);
        query.rect = rect(20, 0, 25, 10);
        let cell = index.tile(&catalog, &query, &limits, &job).unwrap();
        assert!(!cell.metadata.truncated);
        assert_eq!(cell.tile.records.len(), 1);
        assert_eq!(
            cell.tile.records[0].object,
            Some(ObjectId {
                kind: ObjectKind::Pin,
                raw: 1
            })
        );
        assert_eq!(cell.tile.records[0].coordinates, [21, 2, 23, 4]);
        query.layers.clear();
        let hidden = index.tile(&catalog, &query, &limits, &job).unwrap();
        assert!(!hidden.metadata.truncated);
        assert_eq!(hidden.tile.key, cell.tile.key);
        assert_eq!(hidden.tile.records, []);
    }
}

#[test]
fn tiles_use_instance_and_pin_geometry_for_all_orientations() {
    use sc_core::geom::Orient;
    use sc_view::{ObjectId, ObjectKind};
    let db = placed();
    let orientations = [
        Orient::N,
        Orient::S,
        Orient::E,
        Orient::W,
        Orient::FN,
        Orient::FS,
        Orient::FE,
        Orient::FW,
    ];
    let limits = Limits::default();
    let (catalog, _publisher, lease, _view) = publish(&db, &limits);
    let job = Job::new(None);
    let index = SceneIndex::build(&catalog, lease.id, lease.key, &limits, &job).unwrap();
    let query = TileQuery {
        bounds: sc_view::request::TileBounds::Clipped,
        lease: lease.id,
        key: lease.key,
        rect: rect(0, 0, 200, 40),
        lod: 3,
        min_area: 0,
        layers: vec![LayerKind::Rows, LayerKind::Instances, LayerKind::Pins],
        max_records: 100,
    };
    let result = index.tile(&catalog, &query, &limits, &job).unwrap();
    let pin_boxes = [
        [1, 2, 3, 4],
        [22, 6, 24, 8],
        [42, 2, 44, 4],
        [66, 1, 68, 3],
        [82, 2, 84, 4],
        [101, 6, 103, 8],
        [126, 2, 128, 4],
        [142, 1, 144, 3],
    ];
    for (i, expected) in pin_boxes.into_iter().enumerate() {
        let instance = result
            .tile
            .records
            .iter()
            .find(|r| {
                r.object
                    == Some(ObjectId {
                        kind: ObjectKind::Instance,
                        raw: u32::try_from(i).unwrap(),
                    })
            })
            .unwrap();
        let width = if matches!(
            orientations[i],
            Orient::E | Orient::W | Orient::FE | Orient::FW
        ) {
            10
        } else {
            5
        };
        let height = if width == 10 { 5 } else { 10 };
        assert_eq!(
            instance.coordinates,
            [
                i32::try_from(i).unwrap() * 20,
                0,
                i32::try_from(i).unwrap() * 20 + width,
                height
            ]
        );
        let pin = result
            .tile
            .records
            .iter()
            .find(|r| {
                r.object
                    == Some(ObjectId {
                        kind: ObjectKind::Pin,
                        raw: u32::try_from(i).unwrap(),
                    })
            })
            .unwrap();
        assert_eq!(pin.coordinates, expected);
    }
    let row = result
        .tile
        .records
        .iter()
        .find(|r| {
            r.object
                == Some(ObjectId {
                    kind: ObjectKind::Row,
                    raw: 0,
                })
        })
        .unwrap();
    assert_eq!(row.coordinates, [0, 20, 20, 30]);
}

#[allow(clippy::unwrap_used, reason = "known-valid physical I/O fixture")]
fn physical_io() -> Db {
    use sc_core::geom::Orient;
    use sc_db::{PlaceStatus, PortDir};
    let mut db = Db::new();
    db.configure_view_accounting(100_000);
    let mut tx = db.begin();
    let top = tx.add_module("top");
    tx.set_top(Some(top)).unwrap();
    let port = tx.add_port(top, "external", None, PortDir::Input).unwrap();
    for (i, orient) in [
        Orient::N,
        Orient::S,
        Orient::E,
        Orient::W,
        Orient::FN,
        Orient::FS,
        Orient::FE,
        Orient::FW,
    ]
    .into_iter()
    .enumerate()
    {
        let pin = tx.add_io_pin(port).unwrap();
        tx.set_io_pin_shape(pin, None, rect(-2, -1, 4, 3)).unwrap();
        tx.place_io_pin(
            pin,
            Point {
                x: 20 + i32::try_from(i).unwrap() * 20,
                y: 20,
            },
            orient,
            if i % 2 == 0 {
                PlaceStatus::Placed
            } else {
                PlaceStatus::Fixed
            },
        )
        .unwrap();
    }
    let _ = tx.commit("physical I/O");
    db
}

#[test]
fn physical_io_tiles_keep_ids_and_oriented_offsets_through_clipping() {
    use sc_view::{ObjectId, ObjectKind};
    let db = physical_io();
    let before = db.snapshot();
    let limits = Limits::default();
    let (catalog, _publisher, lease, _view) = publish(&db, &limits);
    let job = Job::new(None);
    let index = SceneIndex::build(&catalog, lease.id, lease.key, &limits, &job).unwrap();
    let mut query = TileQuery {
        bounds: sc_view::request::TileBounds::Clipped,
        lease: lease.id,
        key: lease.key,
        rect: rect(0, 0, 200, 40),
        lod: 3,
        min_area: 0,
        layers: vec![LayerKind::Pins],
        max_records: 100,
    };
    let reply = index.tile(&catalog, &query, &limits, &job).unwrap();
    assert_eq!(reply.tile.records.len(), 8);
    assert_eq!(reply.metadata.data.unavailable_layers, []);
    for (i, expected) in [
        [18, 19, 24, 23],
        [36, 17, 42, 21],
        [59, 16, 63, 22],
        [77, 18, 81, 24],
        [96, 19, 102, 23],
        [118, 17, 124, 21],
        [137, 16, 141, 22],
        [159, 18, 163, 24],
    ]
    .into_iter()
    .enumerate()
    {
        let record = &reply.tile.records[i];
        assert_eq!(record.layer, LayerKind::Pins);
        assert_eq!(
            record.object,
            Some(ObjectId {
                kind: ObjectKind::IoPin,
                raw: u32::try_from(i).unwrap(),
            })
        );
        assert_eq!(record.coordinates, expected);
        assert_eq!(record.value, RecordValue::Rectangle);
    }
    assert!(!reply.metadata.truncated);
    query.rect = rect(20, 20, 22, 22);
    let clipped = index.tile(&catalog, &query, &limits, &job).unwrap();
    assert_eq!(clipped.tile.records.len(), 1);
    assert_eq!(clipped.tile.records[0].object, reply.tile.records[0].object);
    assert_eq!(clipped.tile.records[0].coordinates, [20, 20, 22, 22]);
    query.rect = rect(24, 0, 36, 40);
    let touching = index.tile(&catalog, &query, &limits, &job).unwrap();
    assert_eq!(touching.tile.records, []);
    assert_eq!(touching.metadata.data.unavailable_layers, []);
    query.rect = rect(0, 30, 200, 40);
    let offscreen = index.tile(&catalog, &query, &limits, &job).unwrap();
    assert_eq!(offscreen.tile.records, []);
    query.rect = rect(0, 0, 200, 40);
    query.layers = vec![LayerKind::Instances];
    let hidden = index.tile(&catalog, &query, &limits, &job).unwrap();
    assert_eq!(hidden.tile.records, []);
    assert_eq!(db.snapshot().epoch, before.epoch);
    assert!(db.snapshot().design.content_eq(&before.design));
}

#[test]
fn physical_io_tiles_report_exact_omissions_and_ignore_deleted_shapes() {
    use sc_core::{geom::Orient, id::PortId};
    use sc_db::{PlaceStatus, PortDir};
    // Missing omission branches, or treating a deleted shape as live, breaks this test.
    for (case, expected_reason) in [
        (0, ""),
        (1, "unplaced objects have no geometry"),
        (2, "pin shapes are unavailable"),
        (3, "pin shapes are unavailable"),
    ] {
        for partial in [false, true] {
            let mut db = if partial { physical_io() } else { Db::new() };
            db.configure_view_accounting(100_000);
            let mut tx = db.begin();
            let port = if partial {
                PortId::new(0)
            } else {
                let top = tx.add_module("top");
                tx.set_top(Some(top)).unwrap();
                tx.add_port(top, "external", None, PortDir::Input).unwrap()
            };
            let pin = tx.add_io_pin(port).unwrap();
            if case <= 1 {
                tx.set_io_pin_shape(pin, None, rect(-2, -1, 4, 3)).unwrap();
            } else if case == 3 {
                tx.set_io_pin_shape(pin, None, rect(1, 2, 1, 5)).unwrap();
            }
            if case != 1 {
                tx.place_io_pin(pin, Point { x: 20, y: 20 }, Orient::N, PlaceStatus::Fixed)
                    .unwrap();
            }
            if case == 0 {
                tx.delete_io_pin(pin).unwrap();
            }
            let _ = tx.commit("physical I/O omissions");
            let before = db.snapshot();
            let limits = Limits::default();
            let (catalog, _publisher, lease, _view) = publish(&db, &limits);
            let job = Job::new(None);
            let index = SceneIndex::build(&catalog, lease.id, lease.key, &limits, &job).unwrap();
            if !partial {
                // Each of the two passes visits only the omitted or deleted I/O row.
                assert_eq!(job.progress().done, 2);
            }
            let query = TileQuery {
                bounds: sc_view::request::TileBounds::Clipped,
                lease: lease.id,
                key: lease.key,
                rect: rect(0, 0, 200, 40),
                lod: 3,
                min_area: 0,
                layers: vec![LayerKind::Pins],
                max_records: 100,
            };
            let reply = index.tile(&catalog, &query, &limits, &job).unwrap();
            assert_eq!(reply.tile.records.len(), if partial { 8 } else { 0 });
            assert!(
                reply
                    .tile
                    .records
                    .iter()
                    .all(|r| r.object.unwrap().raw < pin.raw())
            );
            let omissions = &reply.metadata.data.unavailable_layers;
            if expected_reason.is_empty() {
                assert_eq!(omissions, &[]);
            } else {
                assert_eq!(omissions.len(), 1);
                assert_eq!(omissions[0].layer, LayerKind::Pins);
                assert_eq!(omissions[0].reason, expected_reason);
                assert_eq!(omissions[0].partial, partial);
            }
            assert!(!reply.metadata.truncated);
            assert_eq!(db.snapshot().epoch, before.epoch);
            assert!(db.snapshot().design.content_eq(&before.design));
        }
    }
}

#[test]
fn physical_io_tiles_charge_visits_and_release_failed_build_credit() {
    let db = physical_io();
    let before = db.snapshot();
    let limits = Limits::default();
    let (catalog, _publisher, lease, _view) = publish(&db, &limits);
    let budget = catalog.budget();
    let baseline = budget.available_bytes();
    // First pass and second-pass insertion must both charge physical I/O work.
    for work in [1, 10, 30] {
        let error = SceneIndex::build(
            &catalog,
            lease.id,
            lease.key,
            &limits,
            &Job::new(Some(work)),
        )
        .unwrap_err();
        assert_eq!(error.kind, ErrorKind::ResourceExhausted);
        assert_eq!(error.message, "view query work exhausted");
        assert_eq!(budget.available_bytes(), baseline);
    }
    let cancelled = Job::new(None);
    cancelled.cancel();
    let error = SceneIndex::build(&catalog, lease.id, lease.key, &limits, &cancelled).unwrap_err();
    assert_eq!(error.kind, ErrorKind::Cancelled);
    assert_eq!(error.message, "view query cancelled");
    assert_eq!(budget.available_bytes(), baseline);
    let held = budget.reserve(baseline).unwrap();
    let error =
        SceneIndex::build(&catalog, lease.id, lease.key, &limits, &Job::new(None)).unwrap_err();
    assert_eq!(error.kind, ErrorKind::ResourceExhausted);
    assert_eq!(error.message, "view byte budget exhausted");
    drop(held);
    assert_eq!(budget.available_bytes(), baseline);
    let index = SceneIndex::build(&catalog, lease.id, lease.key, &limits, &Job::new(None)).unwrap();
    let indexed = budget.available_bytes();
    let query = TileQuery {
        bounds: sc_view::request::TileBounds::Clipped,
        lease: lease.id,
        key: lease.key,
        rect: rect(0, 0, 200, 40),
        lod: 3,
        min_area: 0,
        layers: vec![LayerKind::Pins],
        max_records: 100,
    };
    let error = index
        .tile(&catalog, &query, &limits, &cancelled)
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Cancelled);
    assert_eq!(error.message, "view query cancelled");
    assert_eq!(budget.available_bytes(), indexed);
    drop(index);
    assert_eq!(budget.available_bytes(), baseline);
    assert_eq!(db.snapshot().epoch, before.epoch);
    assert!(db.snapshot().design.content_eq(&before.design));
}

#[test]
fn physical_io_tiles_refuse_transformed_coordinate_overflow() {
    use sc_core::{geom::Orient, id::IoPinId};
    use sc_db::PlaceStatus;
    let mut db = physical_io();
    let mut tx = db.begin();
    tx.place_io_pin(
        IoPinId::new(0),
        Point { x: i32::MAX, y: 0 },
        Orient::N,
        PlaceStatus::Fixed,
    )
    .unwrap();
    let _ = tx.commit("physical I/O coordinate limit");
    let before = db.snapshot();
    let limits = Limits::default();
    let (catalog, _publisher, lease, _view) = publish(&db, &limits);
    let budget = catalog.budget();
    let baseline = budget.available_bytes();
    let error =
        SceneIndex::build(&catalog, lease.id, lease.key, &limits, &Job::new(None)).unwrap_err();
    assert_eq!(error.kind, ErrorKind::ResourceExhausted);
    assert_eq!(error.message, "scene coordinate exceeds signed DBU range");
    assert_eq!(budget.available_bytes(), baseline);
    assert_eq!(db.snapshot().epoch, before.epoch);
    assert!(db.snapshot().design.content_eq(&before.design));
}

#[test]
fn missing_core_is_reported_without_hiding_the_die() {
    let mut db = Db::new();
    db.configure_view_accounting(100_000);
    let mut tx = db.begin();
    tx.set_die(Some(rect(0, 0, 100, 100))).unwrap();
    let _ = tx.commit("die");
    let limits = Limits::default();
    let config = ViewConfig {
        handoff_slots: 2,
        anchors: 4,
        poll_interval: Duration::from_millis(1),
    };
    let (catalog, mut publisher) =
        ViewCatalog::new(&limits, config, Arc::new(SystemClock::default())).unwrap();
    assert_eq!(
        publisher.try_publish(&db, SessionId([6; 16]), 1, PublicationKind::InputReset),
        PublishOutcome::Queued
    );
    catalog.synchronize();
    let lease = catalog.acquire_latest(ClientId(1)).unwrap();
    let _view = catalog.get(lease.id, lease.key).unwrap();
    let job = Job::new(None);
    let index = SceneIndex::build(&catalog, lease.id, lease.key, &limits, &job).unwrap();
    let query = TileQuery {
        bounds: sc_view::request::TileBounds::Clipped,
        lease: lease.id,
        key: lease.key,
        rect: rect(0, 0, 100, 100),
        lod: 3,
        min_area: 0,
        layers: vec![LayerKind::Die, LayerKind::Core],
        max_records: 16,
    };
    let result = index.tile(&catalog, &query, &limits, &job).unwrap();
    assert_eq!(result.tile.records.len(), 1);
    assert_eq!(result.tile.records[0].layer, LayerKind::Die);
    assert_eq!(result.metadata.key, result.tile.key);
    assert_eq!(result.metadata.data.tile_id, result.tile.tile_id);
    assert_eq!(result.metadata.data.unavailable_layers.len(), 1);
    let unavailable = &result.metadata.data.unavailable_layers[0];
    assert_eq!(unavailable.layer, LayerKind::Core);
    assert!(!unavailable.partial);
    assert!(unavailable.reason.contains("core"));
}

#[test]
fn cancelled_build_and_query_release_reservations() {
    let mut db = Db::new();
    db.configure_view_accounting(100_000);
    let mut tx = db.begin();
    tx.add_blockage(BlockageKind::Placement, rect(0, 0, 100, 100), 0.0, None)
        .unwrap();
    let _ = tx.commit("blockage");
    let limits = Limits::default();
    let config = ViewConfig {
        handoff_slots: 2,
        anchors: 4,
        poll_interval: Duration::from_millis(1),
    };
    let (catalog, mut publisher) =
        ViewCatalog::new(&limits, config, Arc::new(SystemClock::default())).unwrap();
    assert_eq!(
        publisher.try_publish(&db, SessionId([7; 16]), 1, PublicationKind::InputReset),
        PublishOutcome::Queued
    );
    catalog.synchronize();
    let lease = catalog.acquire_latest(ClientId(1)).unwrap();
    let _view = catalog.get(lease.id, lease.key).unwrap();
    let budget = catalog.budget();
    let available = budget.available_bytes();
    let cancelled = Job::new(None);
    cancelled.cancel();
    let error = SceneIndex::build(&catalog, lease.id, lease.key, &limits, &cancelled).unwrap_err();
    assert_eq!(error.kind, ErrorKind::Cancelled);
    assert!(error.message.contains("cancelled"));
    assert_eq!(budget.available_bytes(), available);
    let job = Job::new(None);
    let index = SceneIndex::build(&catalog, lease.id, lease.key, &limits, &job).unwrap();
    assert!(budget.available_bytes() < available);
    let query = TileQuery {
        bounds: sc_view::request::TileBounds::Clipped,
        lease: lease.id,
        key: lease.key,
        rect: rect(200, 200, 300, 300),
        lod: 3,
        min_area: 0,
        layers: vec![LayerKind::Blockages],
        max_records: 16,
    };
    let error = index
        .tile(&catalog, &query, &limits, &cancelled)
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Cancelled);
    assert!(error.message.contains("cancelled"));
    drop(index);
    assert_eq!(budget.available_bytes(), available);
}

#[test]
fn retained_index_rejects_released_lease() {
    let mut db = Db::new();
    db.configure_view_accounting(100_000);
    let limits = Limits::default();
    let config = ViewConfig {
        handoff_slots: 2,
        anchors: 4,
        poll_interval: Duration::from_millis(1),
    };
    let (catalog, mut publisher) =
        ViewCatalog::new(&limits, config, Arc::new(SystemClock::default())).unwrap();
    assert_eq!(
        publisher.try_publish(&db, SessionId([8; 16]), 1, PublicationKind::InputReset),
        PublishOutcome::Queued
    );
    catalog.synchronize();
    let lease = catalog.acquire_latest(ClientId(1)).unwrap();
    let _view = catalog.get(lease.id, lease.key).unwrap();
    let job = Job::new(None);
    let index = SceneIndex::build(&catalog, lease.id, lease.key, &limits, &job).unwrap();
    let query = TileQuery {
        bounds: sc_view::request::TileBounds::Clipped,
        lease: lease.id,
        key: lease.key,
        rect: rect(0, 0, 10, 10),
        lod: 3,
        min_area: 0,
        layers: vec![LayerKind::Die],
        max_records: 1,
    };
    let mut unknown = query.clone();
    unknown.lease = sc_view::LeaseId(u64::MAX);
    let error = index.tile(&catalog, &unknown, &limits, &job).unwrap_err();
    assert_eq!(error.kind, ErrorKind::LeaseExpired);
    assert!(error.message.contains("lease"));
    catalog.release(lease.id).unwrap();
    let error = index.tile(&catalog, &query, &limits, &job).unwrap_err();
    assert_eq!(error.kind, ErrorKind::LeaseExpired);
    assert!(error.message.contains("lease"));
}

#[test]
fn build_refuses_a_stride_below_the_indivisible_insertion_bound() {
    let mut db = Db::new();
    db.configure_view_accounting(100_000);
    let mut tx = db.begin();
    tx.add_blockage(BlockageKind::Placement, rect(0, 0, 10, 10), 0.0, None)
        .unwrap();
    let _ = tx.commit("blockage");
    let limits = Limits {
        query_check_visits: 1,
        ..Limits::default()
    };
    let config = ViewConfig {
        handoff_slots: 2,
        anchors: 4,
        poll_interval: Duration::from_millis(1),
    };
    let (catalog, mut publisher) =
        ViewCatalog::new(&limits, config, Arc::new(SystemClock::default())).unwrap();
    assert_eq!(
        publisher.try_publish(&db, SessionId([9; 16]), 1, PublicationKind::InputReset),
        PublishOutcome::Queued
    );
    catalog.synchronize();
    let lease = catalog.acquire_latest(ClientId(1)).unwrap();
    let _view = catalog.get(lease.id, lease.key).unwrap();
    let error =
        SceneIndex::build(&catalog, lease.id, lease.key, &limits, &Job::new(None)).unwrap_err();
    assert_eq!(error.kind, ErrorKind::ResourceExhausted);
    assert!(error.message.contains("stride"));
}

#[test]
fn build_rejects_a_lease_unknown_to_its_catalog() {
    let mut db = Db::new();
    db.configure_view_accounting(100_000);
    let limits = Limits::default();
    let config = ViewConfig {
        handoff_slots: 2,
        anchors: 4,
        poll_interval: Duration::from_millis(1),
    };
    let (catalog, mut publisher) =
        ViewCatalog::new(&limits, config, Arc::new(SystemClock::default())).unwrap();
    let (other, _publisher) =
        ViewCatalog::new(&limits, config, Arc::new(SystemClock::default())).unwrap();
    assert_eq!(
        publisher.try_publish(&db, SessionId([10; 16]), 1, PublicationKind::InputReset),
        PublishOutcome::Queued
    );
    catalog.synchronize();
    let lease = catalog.acquire_latest(ClientId(1)).unwrap();
    let _view = catalog.get(lease.id, lease.key).unwrap();
    let error =
        SceneIndex::build(&other, lease.id, lease.key, &limits, &Job::new(None)).unwrap_err();
    assert_eq!(error.kind, ErrorKind::LeaseExpired);
    assert!(error.message.contains("lease expired"));
}

#[test]
fn full_signed_coordinate_range_is_queryable() {
    let mut db = Db::new();
    db.configure_view_accounting(100_000);
    let mut tx = db.begin();
    tx.add_blockage(
        BlockageKind::Placement,
        rect(i32::MIN, i32::MIN, i32::MAX, i32::MAX),
        0.0,
        None,
    )
    .unwrap();
    let _ = tx.commit("full range");
    let limits = Limits::default();
    let config = ViewConfig {
        handoff_slots: 2,
        anchors: 4,
        poll_interval: Duration::from_millis(1),
    };
    let (catalog, mut publisher) =
        ViewCatalog::new(&limits, config, Arc::new(SystemClock::default())).unwrap();
    assert_eq!(
        publisher.try_publish(&db, SessionId([11; 16]), 1, PublicationKind::InputReset),
        PublishOutcome::Queued
    );
    catalog.synchronize();
    let lease = catalog.acquire_latest(ClientId(1)).unwrap();
    let _view = catalog.get(lease.id, lease.key).unwrap();
    let job = Job::new(None);
    let index = SceneIndex::build(&catalog, lease.id, lease.key, &limits, &job).unwrap();
    let query = TileQuery {
        bounds: sc_view::request::TileBounds::Clipped,
        lease: lease.id,
        key: lease.key,
        rect: rect(i32::MIN, i32::MIN, i32::MAX, i32::MAX),
        lod: 3,
        min_area: 0,
        layers: vec![LayerKind::Blockages],
        max_records: 2,
    };
    let reply = index.tile(&catalog, &query, &limits, &job).unwrap();
    assert_eq!(
        reply.tile.records[0].coordinates,
        [i32::MIN, i32::MIN, i32::MAX, i32::MAX]
    );
}

#[test]
fn empty_index_requires_credit_before_tree_root_allocation() {
    let mut db = Db::new();
    db.configure_view_accounting(100_000);
    let limits = Limits::default();
    let config = ViewConfig {
        handoff_slots: 2,
        anchors: 4,
        poll_interval: Duration::from_millis(1),
    };
    let (catalog, mut publisher) =
        ViewCatalog::new(&limits, config, Arc::new(SystemClock::default())).unwrap();
    assert_eq!(
        publisher.try_publish(&db, SessionId([12; 16]), 1, PublicationKind::InputReset),
        PublishOutcome::Queued
    );
    catalog.synchronize();
    let lease = catalog.acquire_latest(ClientId(1)).unwrap();
    let _view = catalog.get(lease.id, lease.key).unwrap();
    let budget = catalog.budget();
    let held = budget.reserve(budget.available_bytes()).unwrap();
    let error =
        SceneIndex::build(&catalog, lease.id, lease.key, &limits, &Job::new(None)).unwrap_err();
    assert_eq!(error.kind, ErrorKind::ResourceExhausted);
    assert!(error.message.contains("budget"));
    drop(held);
    assert!(SceneIndex::build(&catalog, lease.id, lease.key, &limits, &Job::new(None)).is_ok());
}

#[allow(clippy::unwrap_used, reason = "known-valid published view fixture")]
fn publish(
    db: &Db,
    limits: &Limits,
) -> (
    ViewCatalog,
    sc_app::view::ViewPublisher,
    sc_app::view::Lease,
    Arc<sc_app::view::PublishedView>,
) {
    let config = ViewConfig {
        handoff_slots: 2,
        anchors: 4,
        poll_interval: Duration::from_millis(1),
    };
    let (catalog, mut publisher) =
        ViewCatalog::new(limits, config, Arc::new(SystemClock::default())).unwrap();
    assert_eq!(
        publisher.try_publish(db, SessionId([41; 16]), 1, PublicationKind::InputReset),
        PublishOutcome::Queued
    );
    catalog.synchronize();
    let lease = catalog.acquire_latest(ClientId(1)).unwrap();
    let view = catalog.get(lease.id, lease.key).unwrap();
    (catalog, publisher, lease, view)
}

fn power_grid_data(a: Point, b: Point) -> sc_floorplan::pdn::data::PdnData {
    use sc_floorplan::pdn::data::{
        Built, Pattern, PatternKind, PdnData, SegRec, Strategy, Supply, SupplyUse,
    };
    PdnData {
        supplies: vec![Supply {
            net: "VPWR".into(),
            use_: SupplyUse::Power,
            pins: vec!["VPWR".into()],
        }],
        patterns: vec![Pattern {
            name: "rails".into(),
            kind: PatternKind::Rails {
                layer: 0,
                pin_layer: None,
            },
        }],
        strategies: vec![Strategy {
            name: "grid".into(),
            pattern: "rails".into(),
            nets: vec!["VPWR".into()],
            region: None,
            via_rules: vec![],
            blockages: vec![],
        }],
        connects: vec![],
        via_arrays: vec![],
        built: vec![Some(Built {
            via_defs: vec![],
            segs: vec![SegRec {
                net: 0,
                layer: 0,
                a,
                b,
                width: 4,
            }],
            vias: vec![],
        })],
    }
}

#[test]
fn committed_power_grid_extension_publishes_and_projects_with_bounded_credit() {
    use sc_core::id::{LayerId, ModuleId};
    use sc_db::{RouteKind, RouteShape, Seg};
    let mut db = placed();
    let mut tx = db.begin();
    let net = tx.add_net("VPWR", ModuleId::new(0)).unwrap();
    let a = Point { x: 10, y: 20 };
    let b = Point { x: 30, y: 20 };
    let mut seg = Seg::wire(net, LayerId::new(0), a, b, 4);
    seg.kind = RouteKind::Special;
    seg.shape = RouteShape::FollowPin;
    tx.add_seg(seg).unwrap();
    let data = power_grid_data(a, b);
    data.validate().unwrap();
    tx.set_extension(Arc::new(data)).unwrap();
    let _ = tx.commit("power grid");
    let limits = Limits::default();
    let config = ViewConfig {
        handoff_slots: 2,
        anchors: 4,
        poll_interval: Duration::from_millis(1),
    };
    let (catalog, mut publisher) =
        ViewCatalog::new(&limits, config, Arc::new(SystemClock::default())).unwrap();
    let budget = catalog.budget();
    let before = budget.available_bytes();
    assert_eq!(
        publisher.try_publish(&db, SessionId([42; 16]), 1, PublicationKind::InputReset),
        PublishOutcome::Queued
    );
    catalog.synchronize();
    let lease = catalog.acquire_latest(ClientId(1)).unwrap();
    let retained_available = budget.available_bytes();
    assert!(retained_available < before);
    assert!(before - retained_available < usize::try_from(limits.view_bytes).unwrap());
    let job = Job::new(None);
    let index = SceneIndex::build(&catalog, lease.id, lease.key, &limits, &job).unwrap();
    let indexed = budget.available_bytes();
    let query = TileQuery {
        bounds: sc_view::request::TileBounds::Source,
        lease: lease.id,
        key: lease.key,
        rect: rect(0, 0, 100, 100),
        lod: 3,
        min_area: 0,
        layers: vec![LayerKind::Routes],
        max_records: 16,
    };
    let tile = index.tile(&catalog, &query, &limits, &job).unwrap();
    assert!(
        tile.tile
            .records
            .iter()
            .any(|record| record.coordinates == [10, 18, 30, 22]
                && record.value == RecordValue::LayerRectangle(0))
    );
    assert!(budget.available_bytes() < indexed);
    drop(tile);
    assert_eq!(budget.available_bytes(), indexed);
    drop(index);
    assert_eq!(budget.available_bytes(), retained_available);
}

#[test]
fn labels_are_bounded_utf8_and_output_credit_outlives_index() {
    let db = placed();
    let limits = Limits {
        tile_label_bytes: 4,
        ..Limits::default()
    };
    let (catalog, _publisher, lease, _view) = publish(&db, &limits);
    let job = Job::new(None);
    let budget = catalog.budget();
    let baseline = budget.available_bytes();
    let index = SceneIndex::build(&catalog, lease.id, lease.key, &limits, &job).unwrap();
    let indexed = budget.available_bytes();
    let q = TileQuery {
        bounds: sc_view::request::TileBounds::Clipped,
        lease: lease.id,
        key: lease.key,
        rect: rect(0, 0, 200, 40),
        lod: 3,
        min_area: 0,
        layers: vec![LayerKind::Labels],
        max_records: 100,
    };
    let reply = index.tile(&catalog, &q, &limits, &job).unwrap();
    assert_eq!(reply.tile.records.len(), 1);
    assert_eq!(reply.tile.records[0].object.unwrap().raw, 0);
    assert_eq!(reply.tile.records[0].value, RecordValue::Label(0));
    assert_eq!(reply.tile.label_pool, [2, 0, b'u', b'0']);
    assert!(reply.metadata.truncated);
    let bytes = sc_view::tile::encode_tile(&reply.tile, &limits).unwrap();
    assert_eq!(
        sc_view::tile::decode_tile(&bytes, &limits).unwrap(),
        reply.tile
    );
    let output_credit = indexed - budget.available_bytes();
    assert!(output_credit > reply.tile.label_pool.len());
    drop(index);
    assert_eq!(budget.available_bytes(), baseline - output_credit);
    drop(reply);
    assert_eq!(budget.available_bytes(), baseline);
}

#[test]
fn lod_aggregates_are_nonselectable_and_explicitly_hide_labels() {
    let db = placed();
    let limits = Limits::default();
    let (catalog, _publisher, lease, _view) = publish(&db, &limits);
    let job = Job::new(None);
    let index = SceneIndex::build(&catalog, lease.id, lease.key, &limits, &job).unwrap();
    let mut q = TileQuery {
        bounds: sc_view::request::TileBounds::Clipped,
        lease: lease.id,
        key: lease.key,
        rect: rect(0, 0, 200, 40),
        lod: 0,
        min_area: 0,
        layers: vec![LayerKind::Instances, LayerKind::Labels],
        max_records: 100,
    };
    let reply = index.tile(&catalog, &q, &limits, &job).unwrap();
    assert_eq!(reply.tile.records.len(), 1);
    assert_eq!(reply.tile.records[0].coordinates, [0, 0, 150, 10]);
    assert_eq!(reply.tile.records[0].object, None);
    assert_eq!(reply.tile.records[0].value, RecordValue::Rectangle);
    assert!(!reply.metadata.truncated);
    let omission = &reply.metadata.data.unavailable_layers[0];
    assert_eq!(omission.layer, LayerKind::Labels);
    assert_eq!(omission.reason, "labels require lod 3");
    assert!(!omission.partial);
    q.lod = 1;
    let reply = index.tile(&catalog, &q, &limits, &job).unwrap();
    assert!(reply.tile.records.len() <= 16);
    assert!(reply.tile.records.iter().all(|r| r.object.is_none()));
    q.lod = 2;
    let reply = index.tile(&catalog, &q, &limits, &job).unwrap();
    assert_eq!(reply.tile.records.len(), 8);
    assert!(reply.tile.records.iter().all(|r| r.object.is_some()));
    q.lod = 3;
    q.rect = rect(0, 0, 6, 10);
    let reply = index.tile(&catalog, &q, &limits, &job).unwrap();
    assert_eq!(reply.tile.records.len(), 2);
    assert!(
        reply
            .tile
            .records
            .iter()
            .all(|r| r.object.unwrap().raw == 0)
    );
}

#[test]
fn omissions_distinguish_valid_empty_partial_and_unavailable_layers() {
    use sc_core::{geom::Orient, id::LibCellId};
    use sc_db::{MasterRef, PlaceStatus};
    let mut db = placed();
    let mut tx = db.begin();
    let top = tx.add_module("extra");
    let missing = tx.add_module("unknown_geometry");
    let inst = tx
        .add_inst("module", top, MasterRef::Module(missing))
        .unwrap();
    tx.place(inst, Point { x: 0, y: 0 }, Orient::N, PlaceStatus::Placed)
        .unwrap();
    let _ = tx
        .add_inst("unplaced", top, MasterRef::LibCell(LibCellId::new(0)))
        .unwrap();
    let _ = tx.add_row(
        "unknown_site",
        "absent",
        Point { x: 0, y: 0 },
        Orient::N,
        2,
        Point { x: 1, y: 0 },
    );
    let _ = tx.commit("omissions");
    let limits = Limits::default();
    let (catalog, _publisher, lease, _view) = publish(&db, &limits);
    let job = Job::new(None);
    let index = SceneIndex::build(&catalog, lease.id, lease.key, &limits, &job).unwrap();
    let q = TileQuery {
        bounds: sc_view::request::TileBounds::Clipped,
        lease: lease.id,
        key: lease.key,
        rect: rect(0, 0, 200, 40),
        lod: 3,
        min_area: 0,
        layers: vec![
            LayerKind::Density,
            LayerKind::Instances,
            LayerKind::Rows,
            LayerKind::LogicalConnections,
            LayerKind::Blockages,
        ],
        max_records: 100,
    };
    let reply = index.tile(&catalog, &q, &limits, &job).unwrap();
    let omissions = &reply.metadata.data.unavailable_layers;
    assert_eq!(
        omissions.iter().map(|o| o.layer).collect::<Vec<_>>(),
        [
            LayerKind::Rows,
            LayerKind::Instances,
            LayerKind::LogicalConnections,
            LayerKind::Density
        ]
    );
    assert_eq!(omissions[0].reason, "site is unavailable");
    assert!(omissions[0].partial);
    assert_eq!(
        omissions[1].reason,
        "library or master is unavailable; unplaced objects have no geometry"
    );
    assert!(omissions[1].partial);
    assert_eq!(omissions[2].reason, "logical connections are unavailable");
    assert!(!omissions[2].partial);
    assert_eq!(omissions[3].reason, "density is unavailable");
    assert!(!omissions[3].partial);
    assert!(!reply.metadata.truncated);
}

#[test]
fn work_is_charged_for_rejected_nodes_and_failed_build_releases_credit() {
    let mut db = Db::new();
    db.configure_view_accounting(100_000);
    let mut tx = db.begin();
    for i in 0..512 {
        tx.add_blockage(
            BlockageKind::Placement,
            rect(i, i, i + 100, i + 100),
            0.0,
            None,
        )
        .unwrap();
    }
    let _ = tx.commit("overlapping geometry");
    let limits = Limits::default();
    let (catalog, _publisher, lease, _view) = publish(&db, &limits);
    let budget = catalog.budget();
    let baseline = budget.available_bytes();
    let failed = SceneIndex::build(
        &catalog,
        lease.id,
        lease.key,
        &limits,
        &Job::new(Some(1500)),
    )
    .unwrap_err();
    assert_eq!(failed.kind, ErrorKind::ResourceExhausted);
    assert_eq!(failed.message, "view query work exhausted");
    assert_eq!(budget.available_bytes(), baseline);
    let index = SceneIndex::build(&catalog, lease.id, lease.key, &limits, &Job::new(None)).unwrap();
    let indexed = budget.available_bytes();
    let mut q = TileQuery {
        bounds: sc_view::request::TileBounds::Clipped,
        lease: lease.id,
        key: lease.key,
        rect: rect(10000, 10000, 11000, 11000),
        lod: 3,
        min_area: 0,
        layers: vec![LayerKind::Blockages],
        max_records: 1,
    };
    for budget in [0, 1] {
        let error = index
            .tile(&catalog, &q, &limits, &Job::new(Some(budget)))
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::ResourceExhausted);
        assert_eq!(error.message, "view query work exhausted");
    }
    assert_eq!(budget.available_bytes(), indexed);
    q.rect = rect(0, 0, 1000, 1000);
    let error = index
        .tile(&catalog, &q, &limits, &Job::new(Some(10)))
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::ResourceExhausted);
    assert_eq!(error.message, "view query work exhausted");
    let mut small_stride = limits.clone();
    small_stride.query_check_visits = 1;
    let reply = index
        .tile(&catalog, &q, &small_stride, &Job::new(None))
        .unwrap();
    assert!(reply.metadata.truncated);
    assert_eq!(reply.tile.records[0].object.unwrap().raw, 0);
}

#[test]
fn build_scratch_is_preadmitted_and_empty_root_is_not_allocated_on_refusal() {
    let mut db = Db::new();
    db.configure_view_accounting(100_000);
    let limits = Limits::default();
    let (catalog, _publisher, lease, _view) = publish(&db, &limits);
    let budget = catalog.budget();
    let baseline = budget.available_bytes();
    let job = Job::new(None);
    let index = SceneIndex::build(&catalog, lease.id, lease.key, &limits, &job).unwrap();
    let retained = baseline - budget.available_bytes();
    drop(index);
    let held = budget.reserve(baseline - retained).unwrap();
    // Enough for the finished index, but not for its transient allocations.
    let ((), measurement) = sc_alloc_probe::measure_peak(|| {
        let error = SceneIndex::build(&catalog, lease.id, lease.key, &limits, &job).unwrap_err();
        assert_eq!(error.kind, ErrorKind::ResourceExhausted);
        assert_eq!(error.message, "view byte budget exhausted");
    });
    assert!(measurement.valid);
    // Only the short error String is allocated; the empty root needs 480 bytes.
    assert!(measurement.peak_bytes < 480, "{measurement:?}");
    assert_eq!(budget.available_bytes(), retained);
    drop(held);
    assert_eq!(budget.available_bytes(), baseline);
}

#[test]
fn row_extents_use_oriented_real_sites_counts_and_vertical_steps() {
    use sc_core::geom::Orient;
    let mut db = Db::new();
    db.configure_view_accounting(100_000);
    let mut tx = db.begin();
    tx.set_libs(library()).unwrap();
    let _ = tx.add_row(
        "vertical",
        "site",
        Point { x: 10, y: 20 },
        Orient::E,
        3,
        Point { x: 0, y: 7 },
    );
    let _ = tx.add_row(
        "backward",
        "site",
        Point { x: 50, y: 20 },
        Orient::FS,
        4,
        Point { x: -5, y: 0 },
    );
    let _ = tx.add_row(
        "empty",
        "site",
        Point { x: 0, y: 0 },
        Orient::N,
        0,
        Point { x: 5, y: 0 },
    );
    let _ = tx.commit("rows");
    let limits = Limits::default();
    let (catalog, _publisher, lease, _view) = publish(&db, &limits);
    let job = Job::new(None);
    let index = SceneIndex::build(&catalog, lease.id, lease.key, &limits, &job).unwrap();
    let q = TileQuery {
        bounds: sc_view::request::TileBounds::Clipped,
        lease: lease.id,
        key: lease.key,
        rect: rect(0, 0, 100, 100),
        lod: 3,
        min_area: 0,
        layers: vec![LayerKind::Rows],
        max_records: 10,
    };
    let reply = index.tile(&catalog, &q, &limits, &job).unwrap();
    assert_eq!(reply.tile.records.len(), 2);
    assert_eq!(reply.tile.records[0].coordinates, [10, 20, 20, 39]);
    assert_eq!(reply.tile.records[1].coordinates, [35, 20, 55, 30]);
    assert_eq!(reply.metadata.data.unavailable_layers, []);
}

#[test]
fn retained_scene_checks_expiry_disconnect_and_complete_generation_key() {
    use sc_app::view::Clock;
    use std::sync::atomic::{AtomicU64, Ordering};
    #[derive(Default)]
    struct FakeClock(AtomicU64);
    impl Clock for FakeClock {
        fn now(&self) -> Duration {
            Duration::from_millis(self.0.load(Ordering::SeqCst))
        }
        fn retained_bytes(&self) -> Option<usize> {
            Some(0)
        }
    }
    for expired in [false, true] {
        let db = placed();
        let limits = Limits::default();
        let clock = Arc::new(FakeClock::default());
        let config = ViewConfig {
            handoff_slots: 2,
            anchors: 4,
            poll_interval: Duration::from_millis(1),
        };
        let (catalog, mut publisher) = ViewCatalog::new(&limits, config, clock.clone()).unwrap();
        assert_eq!(
            publisher.try_publish(&db, SessionId([52; 16]), 1, PublicationKind::InputReset),
            PublishOutcome::Queued
        );
        catalog.synchronize();
        let lease = catalog.acquire_latest(ClientId(1)).unwrap();
        let _view = catalog.get(lease.id, lease.key).unwrap();
        let job = Job::new(None);
        let index = SceneIndex::build(&catalog, lease.id, lease.key, &limits, &job).unwrap();
        let mut q = TileQuery {
            bounds: sc_view::request::TileBounds::Clipped,
            lease: lease.id,
            key: lease.key,
            rect: rect(0, 0, 200, 40),
            lod: 3,
            min_area: 0,
            layers: vec![LayerKind::Instances],
            max_records: 10,
        };
        q.key.generation += 1;
        let error = index.tile(&catalog, &q, &limits, &job).unwrap_err();
        assert_eq!(error.kind, ErrorKind::StaleView);
        assert!(error.message.contains("key"));
        q.key = lease.key;
        if expired {
            clock.0.store(limits.lease_idle_ms, Ordering::SeqCst);
        } else {
            catalog.disconnect(ClientId(1));
        }
        let error = index.tile(&catalog, &q, &limits, &job).unwrap_err();
        assert_eq!(error.kind, ErrorKind::LeaseExpired);
        assert!(error.message.contains("lease"));
    }
}

#[test]
fn query_limits_refuse_long_labels_and_bound_small_frames() {
    use sc_core::{
        geom::Orient,
        id::{LibCellId, ModuleId},
    };
    use sc_db::{MasterRef, PlaceStatus};
    let mut db = placed();
    let mut tx = db.begin();
    let inst = tx
        .add_inst(
            "long_instance_label",
            ModuleId::new(0),
            MasterRef::LibCell(LibCellId::new(0)),
        )
        .unwrap();
    tx.place(inst, Point { x: 160, y: 0 }, Orient::N, PlaceStatus::Placed)
        .unwrap();
    let _ = tx.commit("long label");
    let limits = Limits::default();
    let (catalog, _publisher, lease, _view) = publish(&db, &limits);
    let job = Job::new(None);
    let index = SceneIndex::build(&catalog, lease.id, lease.key, &limits, &job).unwrap();
    let q = TileQuery {
        bounds: sc_view::request::TileBounds::Clipped,
        lease: lease.id,
        key: lease.key,
        rect: rect(0, 0, 200, 40),
        lod: 3,
        min_area: 0,
        layers: vec![LayerKind::Labels],
        max_records: 10,
    };
    let mut small = limits.clone();
    small.string_bytes = 1;
    let error = index.tile(&catalog, &q, &small, &job).unwrap_err();
    assert_eq!(error.kind, ErrorKind::ResourceExhausted);
    assert_eq!(error.message, "technology layer name exceeds string limit");
    small.string_bytes = 5;
    let error = index.tile(&catalog, &q, &small, &job).unwrap_err();
    assert_eq!(error.kind, ErrorKind::ResourceExhausted);
    assert_eq!(error.message, "tile label exceeds string limit");
    small = limits.clone();
    small.frame_bytes = 64;
    small.json_bytes = 64;
    let error = index.tile(&catalog, &q, &small, &job).unwrap_err();
    assert_eq!(error.kind, ErrorKind::ResourceExhausted);
    assert_eq!(error.message, "tile metadata exceeds JSON byte limit");
    let mut invalid = q;
    invalid.lod = 4;
    let error = index.tile(&catalog, &invalid, &limits, &job).unwrap_err();
    assert_eq!(error.kind, ErrorKind::InvalidParams);
    assert_eq!(error.message, "lod must be in 0..=3");
}

#[test]
fn removed_instance_is_absent_from_new_view_and_old_index_rejects_new_key() {
    use sc_core::id::InstId;
    let mut db = placed();
    let limits = Limits::default();
    let (catalog, mut publisher, lease, _view) = publish(&db, &limits);
    let job = Job::new(None);
    let old_index = SceneIndex::build(&catalog, lease.id, lease.key, &limits, &job).unwrap();
    let mut tx = db.begin();
    tx.delete_inst(InstId::new(0)).unwrap();
    let _ = tx.commit("remove selected instance");
    assert_eq!(
        publisher.try_publish(
            &db,
            lease.key.session,
            lease.key.design,
            PublicationKind::InputReset
        ),
        PublishOutcome::Queued
    );
    catalog.synchronize();
    let new_lease = catalog.acquire_latest(ClientId(2)).unwrap();
    assert_ne!(new_lease.key, lease.key);
    let _new_view = catalog.get(new_lease.id, new_lease.key).unwrap();
    let index = SceneIndex::build(&catalog, new_lease.id, new_lease.key, &limits, &job).unwrap();
    let mut q = TileQuery {
        bounds: sc_view::request::TileBounds::Clipped,
        lease: new_lease.id,
        key: new_lease.key,
        rect: rect(0, 0, 200, 40),
        lod: 3,
        min_area: 0,
        layers: vec![LayerKind::Instances],
        max_records: 10,
    };
    let reply = index.tile(&catalog, &q, &limits, &job).unwrap();
    assert_eq!(
        reply
            .tile
            .records
            .iter()
            .map(|r| r.object.unwrap().raw)
            .collect::<Vec<_>>(),
        (1..8).collect::<Vec<_>>()
    );
    let error = old_index.tile(&catalog, &q, &limits, &job).unwrap_err();
    assert_eq!(error.kind, ErrorKind::StaleView);
    assert_eq!(error.message, "scene key does not match query key");
    q.lease = lease.id;
    q.key = lease.key;
    let old = old_index.tile(&catalog, &q, &limits, &job).unwrap();
    assert_eq!(old.tile.records[0].object.unwrap().raw, 0);
}

#[test]
fn absent_library_and_pin_shapes_have_explicit_availability() {
    use sc_core::{geom::Orient, id::InstId};
    use sc_db::{MasterRef, PlaceStatus};
    let limits = Limits::default();
    let job = Job::new(None);
    let mut db = Db::new();
    db.configure_view_accounting(100_000);
    let mut tx = db.begin();
    let top = tx.add_module("top");
    let master = tx.add_module("master");
    let inst = tx.add_inst("u0", top, MasterRef::Module(master)).unwrap();
    tx.place(inst, Point { x: 0, y: 0 }, Orient::N, PlaceStatus::Placed)
        .unwrap();
    let _ = tx.add_pin(inst, "a").unwrap();
    let _ = tx.commit("no library");
    let (catalog, _publisher, lease, _view) = publish(&db, &limits);
    let index = SceneIndex::build(&catalog, lease.id, lease.key, &limits, &job).unwrap();
    let q = TileQuery {
        bounds: sc_view::request::TileBounds::Clipped,
        lease: lease.id,
        key: lease.key,
        rect: rect(0, 0, 200, 40),
        lod: 3,
        min_area: 0,
        layers: vec![LayerKind::Instances, LayerKind::Pins],
        max_records: 100,
    };
    let reply = index.tile(&catalog, &q, &limits, &job).unwrap();
    assert_eq!(reply.tile.records, []);
    assert_eq!(
        reply
            .metadata
            .data
            .unavailable_layers
            .iter()
            .map(|o| (o.layer, o.reason.as_str(), o.partial))
            .collect::<Vec<_>>(),
        [
            (
                LayerKind::Instances,
                "library or master is unavailable",
                false
            ),
            (LayerKind::Pins, "library or master is unavailable", false)
        ]
    );
    let mut db = placed();
    let mut tx = db.begin();
    let _ = tx.add_pin(InstId::new(0), "missing_shape").unwrap();
    let _ = tx.commit("missing shape");
    let (catalog, _publisher, lease, _view) = publish(&db, &limits);
    let index = SceneIndex::build(&catalog, lease.id, lease.key, &limits, &job).unwrap();
    let q = TileQuery {
        bounds: sc_view::request::TileBounds::Clipped,
        lease: lease.id,
        key: lease.key,
        layers: vec![LayerKind::Pins],
        ..q
    };
    let reply = index.tile(&catalog, &q, &limits, &job).unwrap();
    assert_eq!(reply.tile.records.len(), 8);
    assert_eq!(
        reply.metadata.data.unavailable_layers[0].layer,
        LayerKind::Pins
    );
    assert_eq!(
        reply.metadata.data.unavailable_layers[0].reason,
        "pin shapes are unavailable"
    );
    assert!(reply.metadata.data.unavailable_layers[0].partial);
}
