use std::{sync::Arc, time::Duration};

use sc_app::view::{
    ClientId, PublicationKind, PublishOutcome, SystemClock, ViewCatalog, ViewConfig, connectivity,
};
use sc_db::{Db, MasterRef, PortDir};
use sc_kernel::Job;
use sc_view::{
    ObjectId, ObjectKind, SessionId,
    error::ErrorKind,
    limits::Limits,
    request::NetQuery,
    response::{EndpointGeometry, JoinedNet, PathUnavailable},
};

fn object(kind: ObjectKind, raw: u32) -> ObjectId {
    ObjectId { kind, raw }
}

#[allow(clippy::unwrap_used, reason = "known-valid joined boundary fixture")]
fn fixture(shared: bool) -> Db {
    let mut db = Db::new();
    db.configure_view_accounting(100_000);
    let mut tx = db.begin();
    let top = tx.add_module("top");
    let child = tx.add_module("child");
    tx.set_top(Some(top)).unwrap();
    let inner = tx.add_net("inner", child).unwrap();
    let outer = tx.add_net("outer", top).unwrap();
    let separate = tx.add_net("outer", child).unwrap();
    let inst = tx.add_inst("u", top, MasterRef::Module(child)).unwrap();
    for (bit, net) in [(None, inner), (Some(0), separate), (Some(1), separate)] {
        let port = tx.add_port(child, "a", bit, PortDir::Input).unwrap();
        tx.connect_port(port, Some(net)).unwrap();
    }
    let pin = tx.add_pin(inst, "a").unwrap();
    tx.connect(pin, Some(outer)).unwrap();
    let bit_pin = tx.add_pin_bit(inst, "a", Some(0)).unwrap();
    tx.connect(bit_pin, Some(separate)).unwrap();
    let other = tx.add_pin(inst, "different").unwrap();
    tx.connect(other, Some(separate)).unwrap();
    tx.add_pin(inst, "disconnected").unwrap();
    let port = tx.add_port(top, "top_a", None, PortDir::Input).unwrap();
    tx.connect_port(port, Some(outer)).unwrap();
    tx.add_io_pin(port).unwrap();
    if shared {
        tx.add_inst("v", top, MasterRef::Module(child)).unwrap();
    }
    let _ = tx.commit("connectivity fixture");
    db
}

#[allow(
    clippy::unwrap_used,
    reason = "the fixture requires a published leased view"
)]
fn publish(db: &Db, limits: &Limits) -> (ViewCatalog, sc_app::view::ViewPublisher, NetQuery) {
    let (catalog, mut publisher) = ViewCatalog::new(
        limits,
        ViewConfig {
            handoff_slots: 2,
            anchors: 4,
            poll_interval: Duration::from_millis(1),
        },
        Arc::new(SystemClock::default()),
    )
    .unwrap();
    assert_eq!(
        publisher.try_publish(db, SessionId([72; 16]), 1, PublicationKind::InputReset),
        PublishOutcome::Queued
    );
    catalog.synchronize();
    let lease = catalog.acquire_latest(ClientId(1)).unwrap();
    let q = NetQuery {
        lease: lease.id,
        key: lease.key,
        net: object(ObjectKind::Net, 1),
        limit: 2,
        cursor: None,
    };
    (catalog, publisher, q)
}

#[test]
fn joined_boundary_uses_name_and_exact_bit_and_pages_real_endpoints() {
    let db = fixture(false);
    let limits = Limits::default();
    let (catalog, _publisher, mut q) = publish(&db, &limits);
    let budget = catalog.budget();
    let available = budget.available_bytes();
    let first = connectivity::query(&catalog, &q, &limits, &Job::new(None)).unwrap();
    assert_eq!(first.data.net, q.net);
    assert_eq!(
        first.data.joined,
        JoinedNet::Available {
            net: object(ObjectKind::Net, 0)
        }
    );
    assert_eq!(first.data.total_endpoints, 3);
    assert_eq!(first.data.omitted_endpoints, 1);
    assert_eq!(
        first
            .data
            .endpoints
            .iter()
            .map(|e| e.object)
            .collect::<Vec<_>>(),
        [object(ObjectKind::Pin, 0), object(ObjectKind::Port, 0)]
    );
    assert_eq!(
        first.data.endpoints[0].owner,
        object(ObjectKind::Instance, 0)
    );
    assert_eq!(first.data.endpoints[0].name, "a");
    assert_eq!(first.data.endpoints[0].bit, None);
    assert_eq!(first.data.endpoints[0].net, object(ObjectKind::Net, 1));
    assert_eq!(first.data.endpoints[1].net, object(ObjectKind::Net, 0));
    assert!(matches!(
        first.data.endpoints[0].geometry,
        EndpointGeometry::Unavailable { .. }
    ));
    assert_eq!(first.data.unavailable_geometry, 2);
    assert_eq!(first.data.connections, []);
    assert!(first.truncated);
    assert!(budget.available_bytes() < available);
    q.cursor = first.next.clone();
    assert_eq!(
        q.cursor.as_ref().unwrap().0,
        format!(
            "n{}{:016x}{:08x}{:016x}{:016x}{:016x}{:08x}03{:08x}{:016x}",
            "48".repeat(16),
            q.key.design,
            q.key.generation,
            q.key.epoch,
            q.key.revision,
            q.lease.0,
            q.limit,
            q.net.raw,
            2
        )
    );
    let second = connectivity::query(&catalog, &q, &limits, &Job::new(None)).unwrap();
    assert_eq!(
        second
            .data
            .endpoints
            .iter()
            .map(|e| e.object)
            .collect::<Vec<_>>(),
        [object(ObjectKind::Port, 3)]
    );
    assert_eq!(second.data.omitted_endpoints, 2);
    assert!(!second.truncated);
    assert!(second.next.is_none());
    drop(first);
    drop(second);
    assert_eq!(budget.available_bytes(), available);
}

#[test]
fn shared_hierarchy_retains_raw_connectivity_without_fabricated_join() {
    let db = fixture(true);
    let limits = Limits::default();
    let (catalog, _publisher, q) = publish(&db, &limits);
    let page = connectivity::query(&catalog, &q, &limits, &Job::new(None)).unwrap();
    assert_eq!(
        page.data.joined,
        JoinedNet::Unavailable {
            reason: PathUnavailable::SharedOrCyclic
        }
    );
    assert_eq!(page.data.total_endpoints, 2);
    assert_eq!(
        page.data
            .endpoints
            .iter()
            .map(|e| e.object)
            .collect::<Vec<_>>(),
        [object(ObjectKind::Pin, 0), object(ObjectKind::Port, 3)]
    );
}

#[test]
fn distinct_vector_bits_join_their_own_inner_and_outer_raw_nets() {
    let mut db = Db::new();
    db.configure_view_accounting(100_000);
    let mut tx = db.begin();
    let top = tx.add_module("top");
    let child = tx.add_module("child");
    tx.set_top(Some(top)).unwrap();
    let inner0 = tx.add_net("inner0", child).unwrap();
    let inner1 = tx.add_net("inner1", child).unwrap();
    let outer0 = tx.add_net("outer0", top).unwrap();
    let outer1 = tx.add_net("outer1", top).unwrap();
    let inst = tx.add_inst("u", top, MasterRef::Module(child)).unwrap();
    for (bit, inner, outer) in [(0, inner0, outer0), (1, inner1, outer1)] {
        let port = tx.add_port(child, "a", Some(bit), PortDir::Input).unwrap();
        tx.connect_port(port, Some(inner)).unwrap();
        let pin = tx.add_pin_bit(inst, "a", Some(bit)).unwrap();
        tx.connect(pin, Some(outer)).unwrap();
    }
    let _ = tx.commit("vector boundaries");
    let limits = Limits::default();
    let (catalog, _publisher, mut q) = publish(&db, &limits);
    for (raw, inner, outer) in [(0, inner0, outer0), (1, inner1, outer1)] {
        q.net.raw = outer.raw();
        let page = connectivity::query(&catalog, &q, &limits, &Job::new(None)).unwrap();
        assert_eq!(
            page.data.joined,
            JoinedNet::Available {
                net: object(ObjectKind::Net, inner.raw())
            }
        );
        assert_eq!(page.data.total_endpoints, 2);
        assert_eq!(
            page.data
                .endpoints
                .iter()
                .map(|e| e.object)
                .collect::<Vec<_>>(),
            [object(ObjectKind::Pin, raw), object(ObjectKind::Port, raw)]
        );
        assert_eq!(
            page.data.endpoints[0].bit,
            Some(i32::try_from(raw).unwrap())
        );
        assert_eq!(page.data.endpoints[1].bit, page.data.endpoints[0].bit);
        assert_eq!(page.data.endpoints[0].net.raw, outer.raw());
        assert_eq!(page.data.endpoints[1].net.raw, inner.raw());
        assert!(!page.truncated);
    }
}

#[test]
fn connectivity_rejects_changed_cursor_lease_keys_and_resource_exhaustion() {
    let db = fixture(false);
    let limits = Limits::default();
    let (catalog, _publisher, q) = publish(&db, &limits);
    let page = connectivity::query(&catalog, &q, &limits, &Job::new(None)).unwrap();
    let mut next = q.clone();
    next.cursor = page.next.clone();
    for changed in 0..3 {
        let mut bad = next.clone();
        match changed {
            0 => bad.net.raw = 0,
            1 => bad.limit = 1,
            _ => bad.cursor.as_mut().unwrap().0.push('0'),
        }
        let error = connectivity::query(&catalog, &bad, &limits, &Job::new(None)).unwrap_err();
        assert_eq!(error.kind, ErrorKind::InvalidParams);
        assert!(error.message.contains("cursor"));
    }
    for field in 0..5 {
        let mut bad = next.clone();
        match field {
            0 => bad.key.session.0[0] ^= 1,
            1 => bad.key.design += 1,
            2 => bad.key.generation += 1,
            3 => bad.key.epoch += 1,
            _ => bad.key.revision += 1,
        }
        let job = Job::new(None);
        let error = connectivity::query(&catalog, &bad, &limits, &job).unwrap_err();
        assert_eq!(error.kind, ErrorKind::StaleView);
        assert!(error.message.contains("key"));
        assert_eq!(job.progress().done, 0);
    }
    let job = Job::new(Some(1));
    let error = connectivity::query(&catalog, &q, &limits, &job).unwrap_err();
    assert_eq!(error.kind, ErrorKind::ResourceExhausted);
    assert!(error.message.contains("work"));
    let job = Job::new(None);
    job.cancel();
    let error = connectivity::query(&catalog, &q, &limits, &job).unwrap_err();
    assert_eq!(error.kind, ErrorKind::Cancelled);
    assert!(error.message.contains("cancelled"));
    drop(page);
    let budget = catalog.budget();
    let held = budget.reserve(budget.available_bytes()).unwrap();
    let error = connectivity::query(&catalog, &q, &limits, &Job::new(None)).unwrap_err();
    assert_eq!(error.kind, ErrorKind::ResourceExhausted);
    assert!(error.message.contains("budget"));
    drop(held);
    catalog.release(q.lease).unwrap();
    let error = connectivity::query(&catalog, &next, &limits, &Job::new(None)).unwrap_err();
    assert_eq!(error.kind, ErrorKind::LeaseExpired);
    assert!(error.message.contains("lease expired"));
}

fn rect(x0: i32, y0: i32, x1: i32, y1: i32) -> sc_core::geom::Rect {
    use sc_core::geom::{Point, Rect};
    Rect::new(Point { x: x0, y: y0 }, Point { x: x1, y: y1 })
}

#[allow(
    clippy::too_many_lines,
    clippy::unwrap_used,
    reason = "one known-valid real library with two asymmetric pin shapes"
)]
fn library() -> sc_db::LibSet {
    use sc_core::{
        geom::Point,
        id::{FootprintId, LayerId, LibCellId},
    };
    use sc_db::{
        LibSet, LoadedLib,
        library::{
            DelayKind, Direction, Footprint, Layer, LayerKind, Library, Master, MasterClass,
            MasterPin, PinDirection, PinThresholds, PinUse, Shape, Symmetry, Thresholds,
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
            kind: LayerKind::Routing,
            direction: Some(Direction::Horizontal),
            pitch: Point { x: 1, y: 1 },
            offset: Point::default(),
            width: 1,
            r_kohm_per_um: None,
            c_ff_per_um: None,
            via_r_kohm: None,
        }],
        sites: vec![],
        masters: vec![Master {
            name: "cell".into(),
            class: MasterClass::Core,
            size: Point { x: 20, y: 10 },
            site: None,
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
                shapes: vec![
                    Shape {
                        layer: LayerId::new(0),
                        rect: rect(1, 2, 3, 5),
                    },
                    Shape {
                        layer: LayerId::new(0),
                        rect: rect(11, 1, 19, 9),
                    },
                ],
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

#[allow(clippy::unwrap_used, reason = "known-valid physical tile fixture")]
fn physical_tile_fixture() -> Db {
    use sc_core::{
        geom::{Orient, Point},
        id::{LayerId, LibCellId},
    };
    use sc_db::{
        PlaceStatus, RouteKind, RouteShape, RouteStatus, Seg, Via, ViaRef,
        library::{PinUse, Shape, ViaParams},
    };
    let mut lib = library();
    let master = &mut Arc::make_mut(&mut lib.libs[0].library).masters[0];
    let mut power = master.pins[0].clone();
    power.name = "VPWR".into();
    power.use_ = PinUse::Power;
    master.pins.push(power);
    master.obstructions.push(Shape {
        layer: LayerId::new(0),
        rect: rect(2, 1, 6, 3),
    });
    let mut db = Db::new();
    db.configure_view_accounting(100_000);
    let mut tx = db.begin();
    tx.set_libs(lib).unwrap();
    let top = tx.add_module("top");
    tx.set_top(Some(top)).unwrap();
    let net = tx.add_net("vdd", top).unwrap();
    let mut seg = Seg::wire(
        net,
        LayerId::new(0),
        Point { x: 10, y: 20 },
        Point { x: 30, y: 20 },
        4,
    );
    seg.kind = RouteKind::Special;
    seg.shape = RouteShape::FollowPin;
    tx.add_seg(seg).unwrap();
    let params = ViaParams {
        rule: "rule".into(),
        cut_size: Point { x: 2, y: 2 },
        cut_spacing: Point { x: 2, y: 2 },
        enc_bottom: Point { x: 1, y: 1 },
        enc_top: Point { x: 2, y: 2 },
        rows: 1,
        cols: 2,
        origin: Point::default(),
        offset_bottom: Point::default(),
        offset_top: Point::default(),
        pattern: None,
    };
    let def = tx
        .add_via_def(
            "v",
            LayerId::new(0),
            LayerId::new(0),
            LayerId::new(0),
            vec![],
            Some(&params),
        )
        .unwrap();
    tx.add_via(Via {
        net,
        via: ViaRef::Design(def),
        at: Point { x: 40, y: 50 },
        orient: Orient::N,
        kind: RouteKind::Special,
        status: RouteStatus::Fixed,
        shape: RouteShape::Stripe,
    })
    .unwrap();
    let inst = tx
        .add_inst("u", top, MasterRef::LibCell(LibCellId::new(0)))
        .unwrap();
    tx.place(
        inst,
        Point { x: 100, y: 200 },
        Orient::FS,
        PlaceStatus::Placed,
    )
    .unwrap();
    let _ = tx.commit("physical tile");
    db
}

#[test]
fn physical_tile_projects_oriented_library_obstructions_and_power_pins() {
    use sc_app::view::SceneIndex;
    use sc_view::{
        request::{LayerKind, TileBounds, TileQuery},
        tile::RecordValue,
    };
    let db = physical_tile_fixture();
    let limits = Limits::default();
    let (catalog, _publisher, q) = publish(&db, &limits);
    let tile_query = TileQuery {
        lease: q.lease,
        key: q.key,
        rect: rect(0, 0, 500, 500),
        lod: 3,
        min_area: 0,
        bounds: TileBounds::Source,
        layers: vec![
            LayerKind::Routes,
            LayerKind::Vias,
            LayerKind::PowerPins,
            LayerKind::CellObstructions,
        ],
        max_records: 100,
    };
    let scene = SceneIndex::build(&catalog, q.lease, q.key, &limits, &Job::new(None)).unwrap();
    let tile = scene
        .tile(&catalog, &tile_query, &limits, &Job::new(None))
        .unwrap();
    assert_eq!(tile.metadata.data.technology_layers[0].id, 0);
    assert_eq!(tile.metadata.data.technology_layers[0].name, "metal");
    assert!(
        tile.tile
            .records
            .iter()
            .any(|r| r.layer == LayerKind::PowerPins
                && r.object.is_none()
                && r.coordinates == [101, 205, 103, 208]
                && r.value == RecordValue::LayerRectangle(0))
    );
    assert!(
        tile.tile
            .records
            .iter()
            .any(|r| r.layer == LayerKind::CellObstructions
                && r.object.is_none()
                && r.coordinates == [102, 207, 106, 209]
                && r.value == RecordValue::LayerRectangle(0))
    );
    assert!(
        tile.tile
            .records
            .iter()
            .any(|r| r.layer == LayerKind::Routes
                && r.coordinates == [10, 18, 30, 22]
                && r.value == RecordValue::LayerRectangle(0))
    );
    assert!(tile.tile.records.iter().any(|r| r.layer == LayerKind::Vias
        && r.coordinates == [37, 49, 39, 51]
        && r.value
            == RecordValue::ViaRectangle {
                layer: 0,
                cut_layer: 0
            }));
    assert!(tile.tile.records.iter().any(|r| r.layer == LayerKind::Vias
        && r.coordinates == [41, 49, 43, 51]
        && r.value
            == RecordValue::ViaRectangle {
                layer: 0,
                cut_layer: 0
            }));
}

#[test]
fn physical_tile_omits_uncatalogued_routes_and_keeps_unlayered_blockages() {
    use sc_app::view::SceneIndex;
    use sc_core::{geom::Point, id::LayerId};
    use sc_db::{BlockageKind, Seg};
    use sc_view::{
        request::{LayerKind, TileBounds, TileQuery},
        tile::RecordValue,
    };
    let mut db = Db::new();
    db.configure_view_accounting(100_000);
    let mut tx = db.begin();
    let top = tx.add_module("top");
    tx.set_top(Some(top)).unwrap();
    let net = tx.add_net("n", top).unwrap();
    tx.add_seg(Seg::wire(
        net,
        LayerId::new(3),
        Point { x: 10, y: 20 },
        Point { x: 30, y: 20 },
        4,
    ))
    .unwrap();
    tx.add_blockage(
        BlockageKind::Routing,
        rect(1, 1, 3, 3),
        0.0,
        Some(LayerId::new(3)),
    )
    .unwrap();
    tx.add_blockage(BlockageKind::Placement, rect(4, 4, 8, 8), 0.0, None)
        .unwrap();
    let _ = tx.commit("uncatalogued geometry");
    let limits = Limits::default();
    let (catalog, _publisher, q) = publish(&db, &limits);
    let query = TileQuery {
        lease: q.lease,
        key: q.key,
        rect: rect(0, 0, 100, 100),
        lod: 3,
        min_area: 0,
        bounds: TileBounds::Source,
        layers: vec![LayerKind::Blockages, LayerKind::Routes],
        max_records: 100,
    };
    let scene = SceneIndex::build(&catalog, q.lease, q.key, &limits, &Job::new(None)).unwrap();
    let tile = scene
        .tile(&catalog, &query, &limits, &Job::new(None))
        .unwrap();
    assert_eq!(tile.metadata.data.technology_layers, []);
    assert_eq!(tile.tile.records.len(), 1);
    assert_eq!(tile.tile.records[0].coordinates, [4, 4, 8, 8]);
    assert_eq!(tile.tile.records[0].value, RecordValue::Rectangle);
    assert!(
        tile.metadata
            .data
            .unavailable_layers
            .iter()
            .any(|v| v.layer == LayerKind::Routes
                && v.reason.contains("library or master is unavailable")
                && !v.partial)
    );
    assert!(
        tile.metadata
            .data
            .unavailable_layers
            .iter()
            .any(|v| v.layer == LayerKind::Blockages
                && v.reason.contains("library or master is unavailable")
                && v.partial)
    );
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one geometry fixture verifies source identity, orientations and bounded logical lines"
)]
fn logical_connections_use_real_oriented_first_shape_and_distinct_io_source() {
    use sc_core::{
        geom::{Orient, Point},
        id::LibCellId,
    };
    use sc_db::PlaceStatus;
    use sc_view::response::{ConnectionKind, EndpointUnavailable};
    let mut db = Db::new();
    db.configure_view_accounting(100_000);
    let mut tx = db.begin();
    tx.set_libs(library()).unwrap();
    let top = tx.add_module("top");
    tx.set_top(Some(top)).unwrap();
    let net = tx.add_net("net", top).unwrap();
    for (i, (name, orient, status)) in [
        ("a", Orient::E, PlaceStatus::Placed),
        ("a", Orient::FN, PlaceStatus::Placed),
        ("missing", Orient::N, PlaceStatus::Placed),
        ("a", Orient::N, PlaceStatus::Unplaced),
    ]
    .into_iter()
    .enumerate()
    {
        let inst = tx
            .add_inst(&format!("u{i}"), top, MasterRef::LibCell(LibCellId::new(0)))
            .unwrap();
        let index = i32::try_from(i).unwrap();
        tx.place(
            inst,
            Point {
                x: 100 + index * 100,
                y: 200 + index * 100,
            },
            orient,
            status,
        )
        .unwrap();
        let pin = tx.add_pin(inst, name).unwrap();
        tx.connect(pin, Some(net)).unwrap();
    }
    let port = tx
        .add_port(top, "external", Some(-1), PortDir::Input)
        .unwrap();
    tx.connect_port(port, Some(net)).unwrap();
    tx.add_io_pin(port).unwrap(); // Unplaced first row is never used as an anchor.
    let io = tx.add_io_pin(port).unwrap();
    tx.set_io_pin_shape(io, None, rect(-2, -1, 4, 3)).unwrap();
    tx.place_io_pin(io, Point { x: 300, y: 400 }, Orient::W, PlaceStatus::Fixed)
        .unwrap();
    let _ = tx.commit("geometry");
    let limits = Limits::default();
    let (catalog, _publisher, mut q) = publish(&db, &limits);
    q.net.raw = net.raw();
    q.limit = 8;
    let page = connectivity::query(&catalog, &q, &limits, &Job::new(None)).unwrap();
    assert_eq!(page.data.total_endpoints, 5);
    assert_eq!(
        page.data.endpoints[0].geometry,
        EndpointGeometry::Available {
            source: object(ObjectKind::Pin, 0),
            bounds: [102, 217, 105, 219],
            anchor: [102, 217],
            technology_layer: Some(0),
        }
    );
    assert_eq!(
        page.data.endpoints[1].geometry,
        EndpointGeometry::Available {
            source: object(ObjectKind::Pin, 1),
            bounds: [217, 302, 219, 305],
            anchor: [217, 302],
            technology_layer: Some(0),
        }
    );
    assert_eq!(
        page.data.endpoints[2].geometry,
        EndpointGeometry::Unavailable {
            reason: EndpointUnavailable::MissingShapes
        }
    );
    assert_eq!(
        page.data.endpoints[3].geometry,
        EndpointGeometry::Unavailable {
            reason: EndpointUnavailable::Unplaced
        }
    );
    assert_eq!(page.data.endpoints[4].object, object(ObjectKind::Port, 0));
    assert_eq!(page.data.endpoints[4].bit, Some(-1));
    assert_eq!(
        page.data.endpoints[4].geometry,
        EndpointGeometry::Available {
            source: object(ObjectKind::IoPin, 1),
            bounds: [297, 398, 301, 404],
            anchor: [297, 398],
            technology_layer: None,
        }
    );
    assert_eq!(page.data.unavailable_geometry, 2);
    assert_eq!(page.data.connections.len(), 2);
    assert_eq!(
        page.data.connections[0].kind,
        ConnectionKind::LogicalConnection
    );
    assert_eq!(page.data.connections[0].from, object(ObjectKind::Pin, 0));
    assert_eq!(page.data.connections[0].to, object(ObjectKind::Pin, 1));
    assert_eq!(page.data.connections[0].coordinates, [102, 217, 217, 302]);
    assert_eq!(page.data.connections[1].coordinates, [102, 217, 297, 398]);
    let capped = Limits {
        tile_records: 1,
        ..limits.clone()
    };
    let page = connectivity::query(&catalog, &q, &capped, &Job::new(None)).unwrap();
    assert_eq!(page.data.connections.len(), 1);
    assert_eq!(page.data.omitted_connections, 1);
    assert!(page.truncated);
    assert!(page.next.is_none());
    q.limit = 1;
    let page = connectivity::query(&catalog, &q, &limits, &Job::new(None)).unwrap();
    assert_eq!(page.data.connections, []);
    assert_eq!(page.data.omitted_endpoints, 4);
}

#[test]
fn high_degree_net_pages_without_duplicates_and_reports_exact_omissions() {
    use sc_core::id::LibCellId;
    let mut db = Db::new();
    db.configure_view_accounting(100_000);
    let mut tx = db.begin();
    tx.set_libs(library()).unwrap();
    let top = tx.add_module("top");
    tx.set_top(Some(top)).unwrap();
    let net = tx.add_net("net", top).unwrap();
    let inst = tx
        .add_inst("u", top, MasterRef::LibCell(LibCellId::new(0)))
        .unwrap();
    for i in 0..2051 {
        let pin = tx.add_pin(inst, &format!("a{i}")).unwrap();
        tx.connect(pin, Some(net)).unwrap();
    }
    let _ = tx.commit("high degree");
    let limits = Limits::default();
    let (catalog, _publisher, mut q) = publish(&db, &limits);
    q.net.raw = 0;
    q.limit = 127;
    let budget = catalog.budget();
    let available = budget.available_bytes();
    let mut expected = 0u32;
    loop {
        let job = Job::new(None);
        let page = connectivity::query(&catalog, &q, &limits, &job).unwrap();
        if expected == 0 {
            let retained = available - budget.available_bytes();
            assert!(retained < 180_000, "retained {retained}");
            assert!(job.progress().done < 20_000, "work {}", job.progress().done);
            eprintln!(
                "connectivity fixture: 1 module, 1 instance, 1 net, 2051 pins; limit 127; work {}; retained {retained} bytes",
                job.progress().done
            );
        }
        assert_eq!(page.data.total_endpoints, 2051);
        assert_eq!(
            page.data.omitted_endpoints,
            2051 - page.data.endpoints.len() as u64
        );
        for endpoint in &page.data.endpoints {
            assert_eq!(endpoint.object, object(ObjectKind::Pin, expected));
            assert_eq!(endpoint.name, format!("a{expected}"));
            expected += 1;
        }
        if let Some(cursor) = &page.next {
            q.cursor = Some(cursor.clone());
        } else {
            assert!(!page.truncated);
            break;
        }
    }
    assert_eq!(expected, 2051);
    assert_eq!(budget.available_bytes(), available);
}

#[test]
fn deleted_net_and_owners_and_republished_views_never_reuse_old_connectivity() {
    use sc_core::id::{InstId, ModuleId};
    let mut db = fixture(false);
    let limits = Limits::default();
    let (catalog, mut publisher, q) = publish(&db, &limits);
    let first = connectivity::query(&catalog, &q, &limits, &Job::new(None)).unwrap();
    let mut tx = db.begin();
    tx.delete_inst(InstId::new(0)).unwrap();
    let _ = tx.commit("delete owner");
    assert_eq!(
        publisher.try_publish(&db, q.key.session, q.key.design, PublicationKind::Accepted),
        PublishOutcome::Queued
    );
    catalog.synchronize();
    let lease = catalog.acquire_latest(ClientId(2)).unwrap();
    let mut new = q.clone();
    new.lease = lease.id;
    new.key = lease.key;
    let page = connectivity::query(&catalog, &new, &limits, &Job::new(None)).unwrap();
    assert_eq!(page.data.total_endpoints, 1);
    assert_eq!(page.data.endpoints[0].object, object(ObjectKind::Port, 3));
    assert_eq!(
        page.data.joined,
        JoinedNet::Available {
            net: object(ObjectKind::Net, 1)
        }
    );
    new.cursor = first.next.clone();
    let error = connectivity::query(&catalog, &new, &limits, &Job::new(None)).unwrap_err();
    assert_eq!(error.kind, ErrorKind::InvalidParams);
    assert!(error.message.contains("cursor"));
    let old = connectivity::query(&catalog, &q, &limits, &Job::new(None)).unwrap();
    assert_eq!(old.data.total_endpoints, 3);
    drop((first, page, old));
    let mut tx = db.begin();
    let dead = tx.add_net("dead", ModuleId::new(0)).unwrap();
    let _ = tx.commit("new net");
    db.undo().unwrap();
    let mut tx = db.begin();
    tx.add_net("after", ModuleId::new(0)).unwrap();
    let _ = tx.commit("pad tombstone");
    let (catalog, _publisher, mut q) = publish(&db, &limits);
    q.net.raw = dead.raw();
    let error = connectivity::query(&catalog, &q, &limits, &Job::new(None)).unwrap_err();
    assert_eq!(error.kind, ErrorKind::InvalidParams);
    assert!(error.message.contains("live row"));
}

#[test]
fn missing_top_unreachable_and_cycle_have_explicit_raw_identity() {
    use sc_core::id::ModuleId;
    for condition in 0..3 {
        let mut db = fixture(false);
        let mut tx = db.begin();
        tx.delete_io_pin(sc_core::id::IoPinId::new(0)).unwrap();
        let expected = match condition {
            0 => {
                tx.set_top(None).unwrap();
                PathUnavailable::NoTop
            }
            1 => {
                let other = tx.add_module("unrelated");
                tx.set_top(Some(other)).unwrap();
                PathUnavailable::Unreachable
            }
            _ => {
                tx.add_inst(
                    "cycle",
                    ModuleId::new(1),
                    MasterRef::Module(ModuleId::new(0)),
                )
                .unwrap();
                PathUnavailable::SharedOrCyclic
            }
        };
        let _ = tx.commit("hierarchy availability");
        let limits = Limits::default();
        let (catalog, _publisher, q) = publish(&db, &limits);
        let page = connectivity::query(&catalog, &q, &limits, &Job::new(None)).unwrap();
        assert_eq!(
            page.data.joined,
            JoinedNet::Unavailable { reason: expected }
        );
        assert_eq!(page.data.net, q.net);
        assert_eq!(page.data.total_endpoints, 2);
        assert_eq!(
            page.data
                .endpoints
                .iter()
                .map(|e| e.object)
                .collect::<Vec<_>>(),
            [object(ObjectKind::Pin, 0), object(ObjectKind::Port, 3)]
        );
    }
}

#[test]
fn net_query_enforces_table_string_json_frame_output_limits_and_strict_cursor_offsets() {
    let db = fixture(false);
    let limits = Limits::default();
    let (catalog, _publisher, q) = publish(&db, &limits);
    for field in 0..4 {
        let mut small = limits.clone();
        match field {
            0 => small.json_bytes = 8,
            1 => small.frame_bytes = 8,
            2 => small.output_bytes_per_client = 8,
            _ => small.string_bytes = 1,
        }
        let error = connectivity::query(&catalog, &q, &small, &Job::new(None)).unwrap_err();
        assert_eq!(error.kind, ErrorKind::ResourceExhausted);
        assert!(error.message.contains("limit"));
    }
    let mut bad = q.clone();
    bad.limit = 1025;
    let error = connectivity::query(&catalog, &bad, &limits, &Job::new(None)).unwrap_err();
    assert_eq!(error.kind, ErrorKind::InvalidParams);
    assert!(error.message.contains("limit"));
    bad = q.clone();
    bad.net.kind = ObjectKind::Pin;
    let error = connectivity::query(&catalog, &bad, &limits, &Job::new(None)).unwrap_err();
    assert_eq!(error.kind, ErrorKind::InvalidParams);
    assert!(error.message.contains("net.kind"));
    bad = q.clone();
    bad.net.raw = u32::MAX;
    let error = connectivity::query(&catalog, &bad, &limits, &Job::new(None)).unwrap_err();
    assert_eq!(error.kind, ErrorKind::InvalidParams);
    assert!(error.message.contains("live row"));
    let page = connectivity::query(&catalog, &q, &limits, &Job::new(None)).unwrap();
    for offset in [
        "0000000000000000",
        "0000000000000001",
        "0000000000000004",
        "000000000000000A",
    ] {
        bad = q.clone();
        let mut cursor = page.next.clone().unwrap();
        cursor.0.replace_range(123.., offset);
        bad.cursor = Some(cursor);
        let error = connectivity::query(&catalog, &bad, &limits, &Job::new(None)).unwrap_err();
        assert_eq!(error.kind, ErrorKind::InvalidParams);
        assert!(error.message.contains("cursor"));
    }
}
