use std::{sync::Arc, time::Duration};

use sc_app::view::{
    ClientId, PublicationKind, PublishOutcome, SystemClock, ViewCatalog, ViewConfig,
};
use sc_core::geom::Point;
use sc_db::Db;
use sc_kernel::Job;
use sc_view::{SessionId, error::ErrorKind, limits::Limits};

#[allow(clippy::unwrap_used, reason = "the fixture requires a published view")]
fn publish(
    db: &Db,
    limits: &Limits,
    session: SessionId,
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
        publisher.try_publish(db, session, 1, PublicationKind::InputReset),
        PublishOutcome::Queued
    );
    catalog.synchronize();
    let lease = catalog.acquire_latest(ClientId(1)).unwrap();
    let view = catalog.get(lease.id, lease.key).unwrap();
    (catalog, publisher, lease, view)
}

#[test]
fn query_credit_contends_with_publication_and_releases_on_drop() {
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
    let budget = catalog.budget();
    let available = budget.available_bytes();
    let Err(error) = budget.reserve(usize::MAX) else {
        panic!("overflowing reservation unexpectedly succeeded")
    };
    assert_eq!(error.kind, ErrorKind::ResourceExhausted);
    assert!(error.message.contains("budget"));
    assert_eq!(budget.available_bytes(), available);
    let held = budget.reserve(available).unwrap();
    assert_eq!(
        publisher.try_publish(&db, SessionId([1; 16]), 1, PublicationKind::InputReset),
        PublishOutcome::ResourceExhausted
    );
    drop(held);
    assert_eq!(
        publisher.try_publish(&db, SessionId([1; 16]), 1, PublicationKind::InputReset),
        PublishOutcome::Queued
    );
    catalog.synchronize();
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one cursor chain tests page identity, binding and credit lifetime"
)]
fn instance_properties_are_paged_and_cursor_is_bound_to_full_view_and_object() {
    use sc_app::view::properties;
    use sc_core::geom::Orient;
    use sc_db::{MasterRef, PlaceStatus};
    use sc_view::{
        ObjectId, ObjectKind,
        request::PropertiesQuery,
        response::{Property, PropertyMaster, PropertyOrientation},
    };
    let mut db = Db::new();
    db.configure_view_accounting(100_000);
    let mut tx = db.begin();
    let top = tx.add_module("top");
    let master = tx.add_module("unit");
    let inst = tx.add_inst("u0", top, MasterRef::Module(master)).unwrap();
    tx.place(inst, Point { x: 13, y: 29 }, Orient::S, PlaceStatus::Fixed)
        .unwrap();
    let _ = tx.commit("instance");
    let limits = Limits::default();
    let (catalog, _publisher, lease, _view) = publish(&db, &limits, SessionId([1; 16]));
    let job = Job::new(None);
    let query = PropertiesQuery {
        lease: lease.id,
        key: lease.key,
        object: ObjectId {
            kind: ObjectKind::Instance,
            raw: inst.raw(),
        },
        limit: 2,
        cursor: None,
    };
    let budget = catalog.budget();
    let available = budget.available_bytes();
    let first = properties::query(&catalog, &query, &limits, &job).unwrap();
    assert!(budget.available_bytes() < available);
    let charged = available - budget.available_bytes();
    let fixed =
        std::mem::size_of::<sc_view::response::QueryResult<sc_view::response::PropertyPage>>();
    assert_eq!(
        charged,
        fixed + 2 * std::mem::size_of::<Property>() + 7 * (2 + 4) + 2048
    );
    let remaining = budget.available_bytes();
    let held = budget.reserve(remaining - (charged - 1)).unwrap();
    let error = properties::query(&catalog, &query, &limits, &job).unwrap_err();
    assert_eq!(error.kind, ErrorKind::ResourceExhausted);
    assert_eq!(error.message, "view byte budget exhausted");
    assert_eq!(budget.available_bytes(), charged - 1);
    drop(held);
    let held = budget.reserve(remaining - charged).unwrap();
    let exact = properties::query(&catalog, &query, &limits, &job).unwrap();
    assert_eq!(budget.available_bytes(), 0);
    drop(exact);
    drop(held);
    assert_eq!(budget.available_bytes(), remaining);
    eprintln!("property backend fixed={fixed} complete_reserve={charged}");
    assert_eq!(first.data.object, query.object);
    assert_eq!(
        first.data.geometry,
        sc_view::response::ObjectGeometry::Unavailable {
            reason: sc_view::response::GeometryUnavailable::AggregateUnavailable
        }
    );
    assert_eq!(
        first.data.properties,
        vec![
            Property::Name("u0".into()),
            Property::Master(PropertyMaster::Module {
                raw: master.raw(),
                name: "unit".into()
            })
        ]
    );
    assert!(first.truncated);
    let mut next = query.clone();
    next.cursor = first.next.clone();
    let second = properties::query(&catalog, &next, &limits, &job).unwrap();
    assert_eq!(second.data.object, query.object);
    assert_eq!(second.data.geometry, first.data.geometry);
    assert_eq!(
        second.data.properties,
        vec![
            Property::Location { x: 13, y: 29 },
            Property::Orientation(PropertyOrientation::S)
        ]
    );
    let mut last = query.clone();
    last.cursor = second.next.clone();
    let third = properties::query(&catalog, &last, &limits, &job).unwrap();
    assert_eq!(third.data.object, query.object);
    assert_eq!(third.data.geometry, first.data.geometry);
    assert_eq!(
        third.data.properties,
        vec![Property::Status(sc_view::response::PropertyStatus::Fixed)]
    );
    assert!(!third.truncated);
    assert!(third.next.is_none());
    let mut wrong = next.clone();
    wrong.object.raw += 1;
    let error = properties::query(&catalog, &wrong, &limits, &job).unwrap_err();
    assert_eq!(error.kind, ErrorKind::InvalidParams);
    assert!(error.message.contains("cursor"));
    wrong = next.clone();
    wrong.cursor = Some(sc_view::request::Cursor("bad".into()));
    let error = properties::query(&catalog, &wrong, &limits, &job).unwrap_err();
    assert_eq!(error.kind, ErrorKind::InvalidParams);
    assert!(error.message.contains("cursor"));
    wrong = next.clone();
    wrong.limit = 3;
    let error = properties::query(&catalog, &wrong, &limits, &job).unwrap_err();
    assert_eq!(error.kind, ErrorKind::InvalidParams);
    assert!(error.message.contains("cursor"));
    next.key.revision += 1;
    assert_eq!(
        properties::query(&catalog, &next, &limits, &job)
            .unwrap_err()
            .kind,
        ErrorKind::StaleView
    );
    for field in 0..4 {
        let mut stale = query.clone();
        match field {
            0 => stale.key.session = SessionId([9; 16]),
            1 => stale.key.design += 1,
            2 => stale.key.generation += 1,
            _ => stale.key.epoch += 1,
        }
        let error = properties::query(&catalog, &stale, &limits, &job).unwrap_err();
        assert_eq!(error.kind, ErrorKind::StaleView);
        assert!(error.message.contains("key"));
    }
    drop(third);
    drop(second);
    drop(first);
    assert_eq!(budget.available_bytes(), available);
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one source fixture checks unplaced rows, typed errors and independent refusal limits"
)]
fn deleted_instance_properties_report_error_and_unplaced_has_no_location() {
    use sc_app::view::properties;
    use sc_db::MasterRef;
    use sc_view::{
        ObjectId, ObjectKind,
        request::PropertiesQuery,
        response::{Property, PropertyStatus},
    };
    let mut db = Db::new();
    db.configure_view_accounting(100_000);
    let mut tx = db.begin();
    let top = tx.add_module("top");
    let master = tx.add_module("unit");
    let live = tx.add_inst("live", top, MasterRef::Module(master)).unwrap();
    let dead = tx.add_inst("dead", top, MasterRef::Module(master)).unwrap();
    tx.delete_inst(dead).unwrap();
    let _ = tx.commit("instances");
    let limits = Limits::default();
    let (catalog, _publisher, lease, _view) = publish(&db, &limits, SessionId([1; 16]));
    let job = Job::new(None);
    let mut query = PropertiesQuery {
        lease: lease.id,
        key: lease.key,
        object: ObjectId {
            kind: ObjectKind::Instance,
            raw: live.raw(),
        },
        limit: 16,
        cursor: None,
    };
    let result = properties::query(&catalog, &query, &limits, &job).unwrap();
    assert!(
        result
            .data
            .properties
            .contains(&Property::Status(PropertyStatus::Unplaced))
    );
    assert!(
        !result
            .data
            .properties
            .iter()
            .any(|p| matches!(p, Property::Location { .. }))
    );
    let other_config = ViewConfig {
        handoff_slots: 2,
        anchors: 4,
        poll_interval: Duration::from_millis(1),
    };
    let (other_catalog, _other_publisher) =
        ViewCatalog::new(&limits, other_config, Arc::new(SystemClock::default())).unwrap();
    let error = properties::query(&other_catalog, &query, &limits, &job).unwrap_err();
    assert_eq!(error.kind, ErrorKind::LeaseExpired);
    assert!(error.message.contains("lease expired"));
    let short = Limits {
        string_bytes: 1,
        ..limits.clone()
    };
    let error = properties::query(&catalog, &query, &short, &job).unwrap_err();
    assert_eq!(error.kind, ErrorKind::ResourceExhausted);
    assert!(error.message.contains("string"));
    let small = Limits {
        json_bytes: 64,
        ..limits.clone()
    };
    let budget = catalog.budget();
    let before = budget.available_bytes();
    let error = properties::query(&catalog, &query, &small, &job).unwrap_err();
    assert_eq!(error.kind, ErrorKind::ResourceExhausted);
    assert!(error.message.contains("response"));
    assert_eq!(budget.available_bytes(), before);
    for small in [
        Limits {
            frame_bytes: 64,
            ..limits.clone()
        },
        Limits {
            output_bytes_per_client: 64,
            ..limits.clone()
        },
    ] {
        let error = properties::query(&catalog, &query, &small, &job).unwrap_err();
        assert_eq!(error.kind, ErrorKind::ResourceExhausted);
        assert_eq!(error.message, "property response exceeds byte limit");
        assert_eq!(budget.available_bytes(), before);
    }
    let budget = catalog.budget();
    let held = budget.reserve(budget.available_bytes()).unwrap();
    let error = properties::query(&catalog, &query, &limits, &job).unwrap_err();
    assert_eq!(error.kind, ErrorKind::ResourceExhausted);
    assert!(error.message.contains("budget"));
    drop(held);
    let cancelled = Job::new(None);
    cancelled.cancel();
    let error = properties::query(&catalog, &query, &limits, &cancelled).unwrap_err();
    assert_eq!(error.kind, ErrorKind::Cancelled);
    assert!(error.message.contains("cancelled"));
    let spent = Job::new(Some(0));
    let error = properties::query(&catalog, &query, &limits, &spent).unwrap_err();
    assert_eq!(error.kind, ErrorKind::ResourceExhausted);
    assert!(error.message.contains("work"));
    query.object.raw = dead.raw();
    let error = properties::query(&catalog, &query, &limits, &job).unwrap_err();
    assert_eq!(error.kind, ErrorKind::InvalidParams);
    assert!(error.message.contains("instance"));
    query.object.raw = u32::MAX;
    let error = properties::query(&catalog, &query, &limits, &job).unwrap_err();
    assert_eq!(error.kind, ErrorKind::InvalidParams);
    assert_eq!(error.message, "instance is invalid or deleted");
    query.object.kind = ObjectKind::Pin;
    let error = properties::query(&catalog, &query, &limits, &job).unwrap_err();
    assert_eq!(error.kind, ErrorKind::InvalidParams);
    assert_eq!(error.message, "object kind is not instance");
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one real library fixture checks identity and selection geometry"
)]
fn library_master_identity_is_not_a_module_identity() {
    use sc_app::view::properties;
    use sc_core::geom::Orient;
    use sc_core::id::{FootprintId, LibCellId, SiteId};
    use sc_db::{
        LibSet, LoadedLib, MasterRef,
        library::{
            DelayKind, Footprint, Library, Master, MasterClass, Site, SiteClass, Symmetry,
            Thresholds,
        },
    };
    use sc_view::{
        ObjectId, ObjectKind,
        request::PropertiesQuery,
        response::{Property, PropertyMaster},
    };
    let library = Library {
        name: "test".into(),
        dbu_per_micron: 1000,
        manufacturing_grid: 1,
        delay: DelayKind::Unit { delay_ps: 1.0 },
        ref_slew: None,
        thresholds: Thresholds::default(),
        design_rules: sc_db::library::DesignRules::default(),
        source_units: None,
        inputs: vec![],
        layers: vec![],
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
            pins: vec![],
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
    let libs = LibSet::from_libraries(
        "corner",
        vec![LoadedLib {
            path: "test".into(),
            digest: [1; 32],
            library: Arc::new(library),
        }],
    )
    .unwrap();
    let mut db = Db::new();
    db.configure_view_accounting(100_000);
    let mut tx = db.begin();
    tx.set_libs(libs).unwrap();
    let top = tx.add_module("top");
    tx.set_top(Some(top)).unwrap();
    let inst = tx
        .add_inst("cell0", top, MasterRef::LibCell(LibCellId::new(0)))
        .unwrap();
    tx.place(
        inst,
        Point { x: 13, y: 29 },
        sc_core::geom::Orient::E,
        sc_db::PlaceStatus::Placed,
    )
    .unwrap();
    let unplaced = tx
        .add_inst("cell1", top, MasterRef::LibCell(LibCellId::new(0)))
        .unwrap();
    let mut oriented = Vec::new();
    for (index, orientation, bounds) in [
        (0, Orient::N, [-50, 20, -45, 30]),
        (1, Orient::S, [-50, 20, -45, 30]),
        (2, Orient::E, [-50, 20, -40, 25]),
        (3, Orient::W, [-50, 20, -40, 25]),
        (4, Orient::FN, [-50, 20, -45, 30]),
        (5, Orient::FS, [-50, 20, -45, 30]),
        (6, Orient::FE, [-50, 20, -40, 25]),
        (7, Orient::FW, [-50, 20, -40, 25]),
    ] {
        let placed = tx
            .add_inst(
                &format!("oriented{index}"),
                top,
                MasterRef::LibCell(LibCellId::new(0)),
            )
            .unwrap();
        tx.place(
            placed,
            Point { x: -50, y: 20 },
            orientation,
            sc_db::PlaceStatus::Placed,
        )
        .unwrap();
        oriented.push((placed, bounds));
    }
    let _ = tx.commit("library");
    let limits = Limits::default();
    let (catalog, _publisher, lease, _view) = publish(&db, &limits, SessionId([3; 16]));
    let query = PropertiesQuery {
        lease: lease.id,
        key: lease.key,
        object: ObjectId {
            kind: ObjectKind::Instance,
            raw: inst.raw(),
        },
        limit: 16,
        cursor: None,
    };
    let result = properties::query(&catalog, &query, &limits, &Job::new(None)).unwrap();
    assert_eq!(
        result.data.geometry,
        sc_view::response::ObjectGeometry::Available {
            bounds: [13, 29, 23, 34]
        }
    );
    for (placed, bounds) in oriented {
        let mut paged = query.clone();
        paged.object.raw = placed.raw();
        paged.limit = 1;
        let mut count = 0;
        loop {
            let page = properties::query(&catalog, &paged, &limits, &Job::new(None)).unwrap();
            assert_eq!(page.data.object, paged.object);
            assert_eq!(
                page.data.geometry,
                sc_view::response::ObjectGeometry::Available { bounds }
            );
            assert_eq!(page.data.properties.len(), 1);
            count += 1;
            if page.next.is_none() {
                break;
            }
            paged.cursor.clone_from(&page.next);
        }
        assert_eq!(count, 5);
    }
    let mut unplaced_query = query.clone();
    unplaced_query.object.raw = unplaced.raw();
    let unplaced_page =
        properties::query(&catalog, &unplaced_query, &limits, &Job::new(None)).unwrap();
    assert_eq!(
        unplaced_page.data.geometry,
        sc_view::response::ObjectGeometry::Unavailable {
            reason: sc_view::response::GeometryUnavailable::Unplaced
        }
    );
    assert!(
        !unplaced_page
            .data
            .properties
            .iter()
            .any(|property| matches!(
                property,
                Property::Location { .. } | Property::Orientation(_)
            ))
    );
    assert!(
        result
            .data
            .properties
            .contains(&Property::Master(PropertyMaster::LibraryCell {
                raw: 0,
                name: "cell".into()
            }))
    );
    let s = sc_view::request::SearchQuery {
        lease: lease.id,
        key: lease.key,
        limit: 16,
        cursor: None,
        text: "cell".into(),
    };
    let page = sc_app::view::search::query(&catalog, &s, &limits, &Job::new(None)).unwrap();
    assert_eq!(page.data.len(), 2);
    assert_eq!(page.data[0].object.raw, inst.raw());
    assert_eq!(
        page.data[0].geometry,
        sc_view::response::ObjectGeometry::Available {
            bounds: [13, 29, 23, 34]
        }
    );
    assert_eq!(page.data[1].object.raw, unplaced.raw());
    assert_eq!(
        page.data[1].geometry,
        sc_view::response::ObjectGeometry::Unavailable {
            reason: sc_view::response::GeometryUnavailable::Unplaced
        }
    );
    let h = sc_view::request::HierarchyQuery {
        lease: lease.id,
        key: lease.key,
        limit: 16,
        cursor: None,
        parent: Some(page.data[0].object),
    };
    let leaf = sc_app::view::hierarchy::query(&catalog, &h, &limits, &Job::new(None)).unwrap();
    assert_eq!(leaf.data, []);
    assert!(!leaf.truncated);
    assert!(leaf.next.is_none());
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one fixture checks each lease invalidation after a valid continuation"
)]
fn each_view_query_requires_a_live_exact_lease_even_if_view_is_retained() {
    use sc_app::view::{Clock, properties};
    use sc_db::MasterRef;
    use sc_view::{LeaseId, ObjectId, ObjectKind, request::PropertiesQuery};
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
    for case in 0..4 {
        let mut db = Db::new();
        db.configure_view_accounting(100_000);
        let mut tx = db.begin();
        let top = tx.add_module("top");
        let master = tx.add_module("unit");
        let inst = tx.add_inst("u0", top, MasterRef::Module(master)).unwrap();
        tx.set_top(Some(top)).unwrap();
        tx.add_inst("u1", top, MasterRef::Module(master)).unwrap();
        let _ = tx.commit("instance");
        let limits = Limits::default();
        let clock = Arc::new(FakeClock::default());
        let config = ViewConfig {
            handoff_slots: 2,
            anchors: 4,
            poll_interval: Duration::from_millis(1),
        };
        let (catalog, mut publisher) = ViewCatalog::new(&limits, config, clock.clone()).unwrap();
        assert_eq!(
            publisher.try_publish(&db, SessionId([1; 16]), 1, PublicationKind::InputReset),
            PublishOutcome::Queued
        );
        catalog.synchronize();
        let lease = catalog.acquire_latest(ClientId(1)).unwrap();
        let _held_view = catalog.get(lease.id, lease.key).unwrap();
        let mut query = PropertiesQuery {
            lease: lease.id,
            key: lease.key,
            object: ObjectId {
                kind: ObjectKind::Instance,
                raw: inst.raw(),
            },
            limit: 1,
            cursor: None,
        };
        let first = properties::query(&catalog, &query, &limits, &Job::new(None)).unwrap();
        query.cursor = first.next.clone();
        let next = properties::query(&catalog, &query, &limits, &Job::new(None)).unwrap();
        assert_eq!(next.data.object, query.object);
        let mut h = sc_view::request::HierarchyQuery {
            lease: lease.id,
            key: lease.key,
            limit: 1,
            cursor: None,
            parent: Some(ObjectId {
                kind: ObjectKind::Module,
                raw: top.raw(),
            }),
        };
        h.cursor = sc_app::view::hierarchy::query(&catalog, &h, &limits, &Job::new(None))
            .unwrap()
            .next
            .clone();
        let mut s = sc_view::request::SearchQuery {
            lease: lease.id,
            key: lease.key,
            limit: 1,
            cursor: None,
            text: "u".into(),
        };
        s.cursor = sc_app::view::search::query(&catalog, &s, &limits, &Job::new(None))
            .unwrap()
            .next
            .clone();
        assert!(h.cursor.is_some());
        assert!(s.cursor.is_some());
        assert_eq!(
            sc_app::view::hierarchy::query(&catalog, &h, &limits, &Job::new(None))
                .unwrap()
                .data[0]
                .name,
            "u1"
        );
        assert_eq!(
            sc_app::view::search::query(&catalog, &s, &limits, &Job::new(None))
                .unwrap()
                .data[0]
                .name,
            "u1"
        );
        match case {
            0 => {
                query.lease = LeaseId(lease.id.0 + 1);
                query.cursor = None;
            }
            1 => catalog.release(lease.id).unwrap(),
            2 => clock.0.store(limits.lease_idle_ms, Ordering::SeqCst),
            _ => catalog.disconnect(ClientId(1)),
        }
        let error = properties::query(&catalog, &query, &limits, &Job::new(None)).unwrap_err();
        assert_eq!(error.kind, ErrorKind::LeaseExpired, "case {case}");
        assert!(
            error.message.contains("lease expired"),
            "case {case}: {error}"
        );
        h.lease = query.lease;
        s.lease = query.lease;
        for error in [
            sc_app::view::hierarchy::query(&catalog, &h, &limits, &Job::new(None)).unwrap_err(),
            sc_app::view::search::query(&catalog, &s, &limits, &Job::new(None)).unwrap_err(),
        ] {
            assert_eq!(error.kind, ErrorKind::LeaseExpired, "case {case}");
            assert!(error.message.contains("lease expired"));
        }
    }
}

#[test]
fn hierarchy_pages_real_children_in_creation_order() {
    use sc_app::view::hierarchy;
    use sc_db::MasterRef;
    use sc_view::{ObjectId, ObjectKind, request::HierarchyQuery};
    let mut db = Db::new();
    db.configure_view_accounting(100_000);
    let mut tx = db.begin();
    let top = tx.add_module("top");
    let child = tx.add_module("child");
    tx.set_top(Some(top)).unwrap();
    let first = tx.add_inst("α", top, MasterRef::Module(child)).unwrap();
    let dead = tx.add_inst("dead", top, MasterRef::Module(child)).unwrap();
    let last = tx.add_inst("z", top, MasterRef::Module(child)).unwrap();
    tx.delete_inst(dead).unwrap();
    let _ = tx.commit("hierarchy");
    let limits = Limits::default();
    let (catalog, _publisher, lease, _view) = publish(&db, &limits, SessionId([3; 16]));
    let mut q = HierarchyQuery {
        lease: lease.id,
        key: lease.key,
        parent: None,
        limit: 1,
        cursor: None,
    };
    let root = hierarchy::query(&catalog, &q, &limits, &Job::new(None)).unwrap();
    assert_eq!(
        root.data[0].object,
        ObjectId {
            kind: ObjectKind::Module,
            raw: top.raw()
        }
    );
    assert_eq!(root.data[0].name, "top");
    assert!(!root.truncated);
    q.parent = Some(root.data[0].object);
    let page = hierarchy::query(&catalog, &q, &limits, &Job::new(None)).unwrap();
    assert_eq!(
        page.data[0].object,
        ObjectId {
            kind: ObjectKind::Instance,
            raw: first.raw()
        }
    );
    assert_eq!(page.data[0].name, "α");
    assert!(page.truncated);
    q.cursor = page.next.clone();
    let page2 = hierarchy::query(&catalog, &q, &limits, &Job::new(None)).unwrap();
    assert_eq!(
        page2.data[0].object,
        ObjectId {
            kind: ObjectKind::Instance,
            raw: last.raw()
        }
    );
    assert_eq!(page2.data[0].name, "z");
    assert!(!page2.truncated);
    q.parent = Some(ObjectId {
        kind: ObjectKind::Module,
        raw: child.raw(),
    });
    let error = hierarchy::query(&catalog, &q, &limits, &Job::new(None)).unwrap_err();
    assert_eq!(error.kind, ErrorKind::InvalidParams);
    assert!(error.message.contains("cursor"));
    q.cursor = None;
    for parent in [
        ObjectId {
            kind: ObjectKind::Net,
            raw: 0,
        },
        ObjectId {
            kind: ObjectKind::Module,
            raw: u32::MAX,
        },
        ObjectId {
            kind: ObjectKind::Instance,
            raw: dead.raw(),
        },
    ] {
        q.parent = Some(parent);
        let error = hierarchy::query(&catalog, &q, &limits, &Job::new(None)).unwrap_err();
        assert_eq!(error.kind, ErrorKind::InvalidParams);
        assert!(error.message.contains("parent"));
    }
}

#[test]
fn search_pages_instance_and_net_names_without_losing_bit_identity() {
    use sc_app::view::search;
    use sc_db::MasterRef;
    use sc_view::{ObjectId, ObjectKind, request::SearchQuery};
    let mut db = Db::new();
    db.configure_view_accounting(100_000);
    let mut tx = db.begin();
    let top = tx.add_module("top");
    let child = tx.add_module("child");
    tx.set_top(Some(top)).unwrap();
    let inst = tx.add_inst("uα", top, MasterRef::Module(child)).unwrap();
    let net = tx.add_net_bit("α_bus", Some(7), top).unwrap();
    let _ = tx.commit("search");
    let limits = Limits::default();
    let (catalog, _publisher, lease, _view) = publish(&db, &limits, SessionId([4; 16]));
    let mut q = SearchQuery {
        lease: lease.id,
        key: lease.key,
        text: "α".into(),
        limit: 1,
        cursor: None,
    };
    let first = search::query(&catalog, &q, &limits, &Job::new(None)).unwrap();
    assert_eq!(
        first.data[0].object,
        ObjectId {
            kind: ObjectKind::Instance,
            raw: inst.raw()
        }
    );
    assert_eq!(first.data[0].name, "uα");
    assert!(first.truncated);
    q.cursor = first.next.clone();
    let second = search::query(&catalog, &q, &limits, &Job::new(None)).unwrap();
    assert_eq!(
        second.data[0].object,
        ObjectId {
            kind: ObjectKind::Net,
            raw: net.raw()
        }
    );
    assert_eq!(second.data[0].name, "α_bus");
    assert_eq!(second.data[0].bit, Some(7));
    assert!(!second.truncated);
    q.text = "bus".into();
    let error = search::query(&catalog, &q, &limits, &Job::new(None)).unwrap_err();
    assert_eq!(error.kind, ErrorKind::InvalidParams);
    assert!(error.message.contains("cursor"));
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one graph fixture isolates five ancestry cases"
)]
fn selection_paths_require_one_reachable_ancestry_and_preserve_raw_ids() {
    use sc_app::view::{hierarchy, search};
    use sc_db::MasterRef;
    use sc_view::{
        ObjectId, ObjectKind,
        request::{HierarchyQuery, SearchQuery},
        response::{ObjectPath, PathUnavailable},
    };
    for case in 0..5 {
        let mut db = Db::new();
        db.configure_view_accounting(100_000);
        let mut tx = db.begin();
        let top = tx.add_module("top");
        let inner = tx.add_module("inner");
        let leaf = tx.add_module("leaf");
        let orphan = tx.add_module("orphan");
        if case != 4 {
            tx.set_top(Some(top)).unwrap();
        }
        let outer = tx.add_inst("outer", top, MasterRef::Module(inner)).unwrap();
        let deep = tx.add_inst("deep", inner, MasterRef::Module(leaf)).unwrap();
        // An unreachable incoming edge must never make a reachable path ambiguous.
        tx.add_inst("unused", orphan, MasterRef::Module(inner))
            .unwrap();
        let net = tx.add_net_bit("needle", Some(-3), leaf).unwrap();
        let orphan_net = tx.add_net("orphan_net", orphan).unwrap();
        match case {
            1 => {
                tx.add_inst("second", top, MasterRef::Module(inner))
                    .unwrap();
            }
            2 => {
                tx.add_inst("back", leaf, MasterRef::Module(inner)).unwrap();
            }
            3 => {
                tx.add_inst("back", leaf, MasterRef::Module(top)).unwrap();
            }
            _ => {}
        }
        let _ = tx.commit("ancestry");
        let limits = Limits::default();
        let (catalog, _publisher, lease, _view) = publish(&db, &limits, SessionId([5; 16]));
        let mut q = SearchQuery {
            lease: lease.id,
            key: lease.key,
            limit: 16,
            cursor: None,
            text: "needle".into(),
        };
        let page = search::query(&catalog, &q, &limits, &Job::new(None)).unwrap();
        assert_eq!(page.key, lease.key);
        assert_eq!(page.data.len(), 1);
        assert_eq!(
            page.data[0].object,
            ObjectId {
                kind: ObjectKind::Net,
                raw: net.raw()
            }
        );
        assert_eq!(page.data[0].bit, Some(-3));
        let want = match case {
            0 => ObjectPath::Available {
                path: "outer/deep/needle".into(),
            },
            4 => ObjectPath::Unavailable {
                reason: PathUnavailable::NoTop,
            },
            _ => ObjectPath::Unavailable {
                reason: PathUnavailable::SharedOrCyclic,
            },
        };
        assert_eq!(page.data[0].path, want, "case {case}");
        q.text = "orphan_net".into();
        let page = search::query(&catalog, &q, &limits, &Job::new(None)).unwrap();
        assert_eq!(page.data[0].object.raw, orphan_net.raw());
        assert_eq!(
            page.data[0].path,
            ObjectPath::Unavailable {
                reason: if case == 4 {
                    PathUnavailable::NoTop
                } else {
                    PathUnavailable::Unreachable
                }
            }
        );
        q.text = "outer/deep/needle".into();
        let page = search::query(&catalog, &q, &limits, &Job::new(None)).unwrap();
        assert_eq!(page.data.len(), usize::from(case == 0));
        if case == 0 {
            assert_eq!(page.data[0].name, "needle");
        }
        q.text = "Needle".into();
        assert_eq!(
            search::query(&catalog, &q, &limits, &Job::new(None))
                .unwrap()
                .data,
            []
        );
        let mut h = HierarchyQuery {
            lease: lease.id,
            key: lease.key,
            limit: 16,
            cursor: None,
            parent: None,
        };
        if case == 4 {
            let error = hierarchy::query(&catalog, &h, &limits, &Job::new(None)).unwrap_err();
            assert_eq!(error.kind, ErrorKind::Unavailable);
            assert!(error.message.contains("top"));
        }
        for parent in [
            ObjectId {
                kind: ObjectKind::Module,
                raw: inner.raw(),
            },
            ObjectId {
                kind: ObjectKind::Instance,
                raw: outer.raw(),
            },
        ] {
            h.parent = Some(parent);
            let page = hierarchy::query(&catalog, &h, &limits, &Job::new(None)).unwrap();
            assert_eq!(page.data.len(), 1);
            assert_eq!(
                page.data[0].object,
                ObjectId {
                    kind: ObjectKind::Instance,
                    raw: deep.raw()
                }
            );
            assert_eq!(page.data[0].name, "deep");
        }
    }
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one continuation exercises every identity binding"
)]
fn selection_cursors_bind_full_key_lease_query_and_checked_offset() {
    use sc_app::view::{hierarchy, search};
    use sc_view::{
        ObjectId, ObjectKind,
        request::{HierarchyQuery, SearchQuery},
    };
    let mut db = Db::new();
    db.configure_view_accounting(100_000);
    let mut tx = db.begin();
    let top = tx.add_module("top");
    tx.set_top(Some(top)).unwrap();
    tx.add_net("x0", top).unwrap();
    tx.add_net("x1", top).unwrap();
    let _ = tx.commit("cursor");
    let limits = Limits::default();
    let (catalog, _publisher, lease, _view) = publish(&db, &limits, SessionId([6; 16]));
    let mut q = SearchQuery {
        lease: lease.id,
        key: lease.key,
        limit: 1,
        cursor: None,
        text: "x".into(),
    };
    let first = search::query(&catalog, &q, &limits, &Job::new(None)).unwrap();
    q.cursor = first.next.clone();
    assert_eq!(
        search::query(&catalog, &q, &limits, &Job::new(None))
            .unwrap()
            .data[0]
            .name,
        "x1"
    );
    for field in 0..5 {
        let mut changed = q.clone();
        match field {
            0 => changed.key.session = SessionId([0; 16]),
            1 => changed.key.design += 1,
            2 => changed.key.generation += 1,
            3 => changed.key.epoch += 1,
            _ => changed.key.revision += 1,
        }
        let error = search::query(&catalog, &changed, &limits, &Job::new(None)).unwrap_err();
        assert_eq!(error.kind, ErrorKind::StaleView);
        assert!(error.message.contains("key"));
    }
    let other = catalog.acquire_latest(ClientId(2)).unwrap();
    for field in 0..6 {
        let mut changed = q.clone();
        match field {
            0 => changed.lease = other.id,
            1 => changed.limit = 2,
            2 => changed.text = "y".into(),
            3 => changed
                .cursor
                .as_mut()
                .unwrap()
                .0
                .replace_range(123..139, "ffffffffffffffff"),
            4 => changed
                .cursor
                .as_mut()
                .unwrap()
                .0
                .replace_range(123..139, "0000000000000000"),
            _ => changed
                .cursor
                .as_mut()
                .unwrap()
                .0
                .replace_range(123..139, "000000000000000A"),
        }
        let error = search::query(&catalog, &changed, &limits, &Job::new(None)).unwrap_err();
        assert_eq!(error.kind, ErrorKind::InvalidParams, "field {field}");
        assert!(error.message.contains("cursor"));
    }
    let h = HierarchyQuery {
        lease: lease.id,
        key: lease.key,
        limit: 1,
        cursor: q.cursor.clone(),
        parent: Some(ObjectId {
            kind: ObjectKind::Module,
            raw: top.raw(),
        }),
    };
    let error = hierarchy::query(&catalog, &h, &limits, &Job::new(None)).unwrap_err();
    assert_eq!(error.kind, ErrorKind::InvalidParams);
    assert!(error.message.contains("cursor"));
    // Independent sessions have distinct keys. Reusing both the session and
    // catalog-local lease number would describe an indistinguishable valid request.
    let (foreign, _publisher2, _lease2, _view2) = publish(&db, &limits, SessionId([10; 16]));
    let error = search::query(&foreign, &q, &limits, &Job::new(None)).unwrap_err();
    assert_eq!(error.kind, ErrorKind::StaleView);
    assert!(error.message.contains("key"));
    catalog.release(lease.id).unwrap();
    let error = search::query(&catalog, &q, &limits, &Job::new(None)).unwrap_err();
    assert_eq!(error.kind, ErrorKind::LeaseExpired);
    assert!(error.message.contains("lease expired"));
}

#[test]
fn selection_limits_refuse_without_leaking_credit_or_silent_truncation() {
    use sc_app::view::search;
    use sc_view::request::SearchQuery;
    let mut db = Db::new();
    db.configure_view_accounting(100_000);
    let mut tx = db.begin();
    let top = tx.add_module("top");
    tx.set_top(Some(top)).unwrap();
    tx.add_net("first", top).unwrap();
    tx.add_net("second", top).unwrap();
    let _ = tx.commit("limits");
    let limits = Limits::default();
    let (catalog, _publisher, lease, _view) = publish(&db, &limits, SessionId([7; 16]));
    let q = SearchQuery {
        lease: lease.id,
        key: lease.key,
        limit: 1,
        cursor: None,
        text: String::new(),
    };
    let budget = catalog.budget();
    let before = budget.available_bytes();
    for (limits, detail) in [
        (
            Limits {
                string_bytes: 4,
                ..limits.clone()
            },
            "string",
        ),
        (
            Limits {
                string_bytes: 100,
                ..limits.clone()
            },
            "cursor",
        ),
        (
            Limits {
                json_bytes: 64,
                ..limits.clone()
            },
            "response",
        ),
        (
            Limits {
                output_bytes_per_client: 64,
                ..limits.clone()
            },
            "response",
        ),
    ] {
        let error = search::query(&catalog, &q, &limits, &Job::new(None)).unwrap_err();
        assert_eq!(error.kind, ErrorKind::ResourceExhausted);
        assert!(error.message.contains(detail), "{error}");
        assert_eq!(budget.available_bytes(), before);
    }
    let held = budget.reserve(before).unwrap();
    let error = search::query(&catalog, &q, &limits, &Job::new(None)).unwrap_err();
    assert_eq!(error.kind, ErrorKind::ResourceExhausted);
    assert!(error.message.contains("budget"));
    drop(held);
    for work in [0, 130, 150] {
        let error = search::query(&catalog, &q, &limits, &Job::new(Some(work))).unwrap_err();
        assert_eq!(error.kind, ErrorKind::ResourceExhausted);
        assert!(error.message.contains("work"));
        assert_eq!(budget.available_bytes(), before);
    }
    let cancelled = Job::new(None);
    cancelled.cancel();
    let error = search::query(&catalog, &q, &limits, &cancelled).unwrap_err();
    assert_eq!(error.kind, ErrorKind::Cancelled);
    assert!(error.message.contains("cancelled"));
    let independent = Job::new(None);
    let output = search::query(&catalog, &q, &limits, &independent).unwrap();
    assert_eq!(output.data[0].name, "first");
    assert!(budget.available_bytes() < before);
    drop(output);
    assert_eq!(budget.available_bytes(), before);
}

#[test]
fn selection_deep_path_checks_string_and_work_limits() {
    use sc_app::view::search;
    use sc_db::MasterRef;
    use sc_view::{request::SearchQuery, response::ObjectPath};
    let mut db = Db::new();
    db.configure_view_accounting(100_000);
    let mut tx = db.begin();
    let top = tx.add_module("top");
    tx.set_top(Some(top)).unwrap();
    let mut parent = top;
    for _ in 0..128 {
        let next = tx.add_module("child");
        tx.add_inst("u", parent, MasterRef::Module(next)).unwrap();
        parent = next;
    }
    tx.add_net("last", parent).unwrap();
    let _ = tx.commit("deep");
    let limits = Limits {
        query_check_visits: 1,
        ..Limits::default()
    };
    let (catalog, _publisher, lease, _view) = publish(&db, &limits, SessionId([8; 16]));
    let q = SearchQuery {
        lease: lease.id,
        key: lease.key,
        limit: 1,
        cursor: None,
        text: "last".into(),
    };
    let output = search::query(&catalog, &q, &limits, &Job::new(None)).unwrap();
    assert_eq!(
        output.data[0].path,
        ObjectPath::Available {
            path: format!("{}last", "u/".repeat(128))
        }
    );
    let short = Limits {
        string_bytes: 128,
        ..limits.clone()
    };
    let error = search::query(&catalog, &q, &short, &Job::new(None)).unwrap_err();
    assert_eq!(error.kind, ErrorKind::ResourceExhausted);
    assert!(error.message.contains("path exceeds string"));
    let error = search::query(&catalog, &q, &limits, &Job::new(Some(5000))).unwrap_err();
    assert_eq!(error.kind, ErrorKind::ResourceExhausted);
    assert!(error.message.contains("work"));
}

#[test]
fn selection_page_storage_is_bounded_for_many_rows() {
    use sc_app::view::search;
    use sc_db::MasterRef;
    use sc_view::{ObjectKind, request::SearchQuery};
    let mut db = Db::new();
    db.configure_view_accounting(100_000);
    let mut tx = db.begin();
    let top = tx.add_module("top");
    tx.set_top(Some(top)).unwrap();
    for module in 0..64 {
        let child = tx.add_module("child");
        tx.add_inst(&format!("b{module}"), top, MasterRef::Module(child))
            .unwrap();
        for net in 0..32 {
            tx.add_net(&format!("n{net}"), child).unwrap();
        }
    }
    let _ = tx.commit("many rows");
    let limits = Limits::default();
    let (catalog, _publisher, lease, _view) = publish(&db, &limits, SessionId([9; 16]));
    let q = SearchQuery {
        lease: lease.id,
        key: lease.key,
        limit: 17,
        cursor: None,
        text: "n".into(),
    };
    let job = Job::new(None);
    let budget = catalog.budget();
    let before = budget.available_bytes();
    let page = search::query(&catalog, &q, &limits, &job).unwrap();
    assert_eq!(page.data.len(), 17);
    assert_eq!(page.data[0].object.kind, ObjectKind::Net);
    assert_eq!(page.data[0].object.raw, 0);
    assert_eq!(page.data[16].object.raw, 16);
    assert_eq!(page.data[16].name, "n16");
    assert!(page.truncated);
    let retained = before - budget.available_bytes();
    assert!(retained < 20_000, "retained {retained}");
    assert!(job.progress().done < 10_000, "work {}", job.progress().done);
    eprintln!(
        "selection fixture: 65 modules, 64 instances, 2048 nets; limit 17; work {}; retained {retained} bytes",
        job.progress().done
    );
    let mut next = q.clone();
    next.cursor = page.next.clone();
    let second = search::query(&catalog, &next, &limits, &Job::new(None)).unwrap();
    assert_eq!(second.data[0].object.raw, 17);
    assert_eq!(second.data[16].object.raw, 33);
    drop(second);
    drop(page);
    assert_eq!(budget.available_bytes(), before);
}
