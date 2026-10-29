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
    assert_eq!(first.data.object, query.object);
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
}

#[test]
fn library_master_identity_is_not_a_module_identity() {
    use sc_app::view::properties;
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
            has_liberty: false,
            liberty_footprint: None,
            pins: vec![],
            obstructions: vec![],
            seq: None,
            arcs: vec![],
            family: None,
            footprint: FootprintId::new(0),
        }],
        families: vec![],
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
    let inst = tx
        .add_inst("cell0", top, MasterRef::LibCell(LibCellId::new(0)))
        .unwrap();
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
    assert!(
        result
            .data
            .properties
            .contains(&Property::Master(PropertyMaster::LibraryCell {
                raw: 0,
                name: "cell".into()
            }))
    );
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one fixture checks each lease invalidation after a valid continuation"
)]
fn each_property_request_requires_a_live_exact_lease_even_if_view_is_retained() {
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
    }
}
