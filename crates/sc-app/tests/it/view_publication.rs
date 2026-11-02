use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use std::time::Duration;

use sc_app::view::{ClientId, Clock, PublicationKind, PublishOutcome, ViewCatalog, ViewConfig};
use sc_db::Db;
use sc_view::{SessionId, error::ErrorKind, limits::Limits};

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

#[allow(
    clippy::expect_used,
    reason = "test fixture requires a valid configuration"
)]
fn setup() -> (Db, Arc<FakeClock>, ViewCatalog, sc_app::view::ViewPublisher) {
    let mut db = Db::new();
    db.configure_view_accounting(100_000);
    let clock = Arc::new(FakeClock::default());
    let config = ViewConfig {
        handoff_slots: 2,
        anchors: 4,
        poll_interval: Duration::from_millis(1),
    };
    let (catalog, publisher) = ViewCatalog::new(&Limits::default(), config, clock.clone())
        .expect("valid view configuration");
    (db, clock, catalog, publisher)
}

#[test]
fn exact_keys_and_design_replacement_revoke_old_leases() {
    let (db, _, catalog, mut publisher) = setup();
    let session = SessionId([1; 16]);
    assert_eq!(
        publisher.try_publish(&db, session, 1, PublicationKind::InputReset),
        PublishOutcome::Queued
    );
    catalog.synchronize();
    let lease = catalog.acquire_latest(ClientId(1)).unwrap();
    let mut wrong = lease.key;
    wrong.session = SessionId([2; 16]);
    assert_eq!(
        catalog.get(lease.id, wrong).unwrap_err().kind,
        ErrorKind::StaleView
    );
    wrong = lease.key;
    wrong.revision = 1;
    assert_eq!(
        catalog.get(lease.id, wrong).unwrap_err().kind,
        ErrorKind::StaleView
    );
    assert_eq!(
        publisher.try_publish(&db, session, 2, PublicationKind::InputReset),
        PublishOutcome::Queued
    );
    catalog.synchronize();
    assert_eq!(
        catalog.get(lease.id, lease.key).unwrap_err().kind,
        ErrorKind::LeaseExpired
    );
    let next = catalog.acquire_latest(ClientId(1)).unwrap();
    assert_eq!(next.key.design, 2);
    assert_eq!(next.key.epoch, 0);
    assert_ne!(next.id, lease.id);
}

#[test]
fn renewal_expiry_and_disconnect_observe_idle_deadline() {
    let (db, clock, catalog, mut publisher) = setup();
    assert_eq!(
        publisher.try_publish(&db, SessionId([1; 16]), 1, PublicationKind::InputReset),
        PublishOutcome::Queued
    );
    catalog.synchronize();
    let lease = catalog.acquire_latest(ClientId(1)).unwrap();
    clock.0.store(20_000, Ordering::SeqCst);
    catalog.renew(lease.id).unwrap();
    clock.0.store(79_999, Ordering::SeqCst);
    assert!(catalog.get(lease.id, lease.key).is_ok());
    clock.0.store(80_000, Ordering::SeqCst);
    assert_eq!(
        catalog.get(lease.id, lease.key).unwrap_err().kind,
        ErrorKind::LeaseExpired
    );
    let next = catalog.acquire_latest(ClientId(1)).unwrap();
    catalog.disconnect(ClientId(1));
    assert_eq!(
        catalog.get(next.id, next.key).unwrap_err().kind,
        ErrorKind::LeaseExpired
    );
}

#[test]
fn limits_and_release_are_enforced() {
    let (db, _, catalog, mut publisher) = setup();
    assert_eq!(
        publisher.try_publish(&db, SessionId([1; 16]), 1, PublicationKind::InputReset),
        PublishOutcome::Queued
    );
    catalog.synchronize();
    let first = catalog.acquire_latest(ClientId(1)).unwrap();
    assert_eq!(
        catalog.acquire_latest(ClientId(1)).unwrap_err().kind,
        ErrorKind::ResourceExhausted
    );
    for client in 2..=8 {
        catalog.acquire_latest(ClientId(client)).unwrap();
    }
    assert_eq!(
        catalog.acquire_latest(ClientId(9)).unwrap_err().kind,
        ErrorKind::ResourceExhausted
    );
    catalog.release(first.id).unwrap();
    assert_eq!(
        catalog.get(first.id, first.key).unwrap_err().kind,
        ErrorKind::LeaseExpired
    );
    assert!(catalog.acquire_latest(ClientId(9)).is_ok());
}

#[test]
fn configured_client_counts_preserve_exact_same_key_owners() {
    for count in [2, 3] {
        let limits = Limits {
            lease_per_client: count,
            lease_global: count + 1,
            ..Limits::default()
        };
        let clock = Arc::new(FakeClock::default());
        let (catalog, mut publisher) = ViewCatalog::new(
            &limits,
            ViewConfig {
                handoff_slots: 2,
                anchors: 4,
                poll_interval: Duration::from_millis(1),
            },
            clock.clone(),
        )
        .unwrap();
        let mut db = Db::new();
        db.configure_view_accounting(100_000);
        assert_eq!(
            publisher.try_publish(&db, SessionId([1; 16]), 1, PublicationKind::InputReset),
            PublishOutcome::Queued
        );
        catalog.synchronize();
        let leases: Vec<_> = (0..count)
            .map(|_| catalog.acquire_latest(ClientId(1)).unwrap())
            .collect();
        assert_ne!(leases[0].id, leases[1].id);
        assert_eq!(leases[0].key, leases[1].key);
        let error = catalog.acquire_latest(ClientId(1)).unwrap_err();
        assert_eq!(error.kind, ErrorKind::ResourceExhausted);
        assert_eq!(error.message, "lease limit reached");
        let foreign = catalog.acquire_latest(ClientId(2)).unwrap();
        assert_eq!(
            catalog.acquire_latest(ClientId(3)).unwrap_err().message,
            "lease limit reached"
        );
        clock.0.store(20_000, Ordering::SeqCst);
        catalog.renew(leases[1].id).unwrap();
        catalog.release(leases[0].id).unwrap();
        assert_eq!(
            catalog.release(leases[0].id).unwrap_err().message,
            "lease expired"
        );
        assert_eq!(
            catalog.get(leases[1].id, leases[1].key).unwrap().key(),
            leases[1].key
        );
        clock.0.store(60_000, Ordering::SeqCst);
        assert_eq!(
            catalog.get(foreign.id, foreign.key).unwrap_err().kind,
            ErrorKind::LeaseExpired
        );
        assert_eq!(
            catalog.get(leases[1].id, leases[1].key).unwrap().key(),
            leases[1].key
        );
        catalog.disconnect(ClientId(1));
        assert_eq!(
            catalog
                .get(leases[1].id, leases[1].key)
                .unwrap_err()
                .message,
            "lease expired"
        );
        assert!(catalog.acquire_latest(ClientId(1)).is_ok());
    }
}

#[test]
fn unknown_accounting_refuses_and_resync_restores_latest() {
    let (mut db, _, catalog, mut publisher) = setup();
    let session = SessionId([1; 16]);
    assert_eq!(
        publisher.try_publish(&db, session, 1, PublicationKind::InputReset),
        PublishOutcome::Queued
    );
    catalog.synchronize();
    let epoch = db.snapshot().epoch;
    db.configure_view_accounting(0);
    assert!(matches!(
        publisher.try_publish(&db, session, 1, PublicationKind::Accepted),
        PublishOutcome::AccountingUnavailable(_)
    ));
    assert_eq!(
        catalog.acquire_latest(ClientId(1)).unwrap_err().kind,
        ErrorKind::Unavailable
    );
    assert_eq!(db.snapshot().epoch, epoch);
    db.configure_view_accounting(100_000);
    assert_eq!(
        publisher.try_publish(&db, session, 1, PublicationKind::Accepted),
        PublishOutcome::Queued
    );
    catalog.synchronize();
    assert!(catalog.acquire_latest(ClientId(1)).is_ok());
}

#[test]
fn old_epoch_lease_stays_exact_until_release() {
    let (mut db, _, catalog, mut publisher) = setup();
    let session = SessionId([1; 16]);
    assert_eq!(
        publisher.try_publish(&db, session, 1, PublicationKind::InputReset),
        PublishOutcome::Queued
    );
    catalog.synchronize();
    let lease = catalog.acquire_latest(ClientId(1)).unwrap();
    let mut txn = db.begin();
    txn.add_module("new module");
    let _ = txn.commit("add module");
    assert_eq!(
        publisher.try_publish(&db, session, 1, PublicationKind::Accepted),
        PublishOutcome::Queued
    );
    catalog.synchronize();
    assert_eq!(catalog.get(lease.id, lease.key).unwrap().key().epoch, 0);
    let latest = catalog.acquire_latest(ClientId(2)).unwrap();
    assert_eq!(latest.key.epoch, 1);
    assert_eq!(
        catalog.get(lease.id, latest.key).unwrap_err().kind,
        ErrorKind::StaleView
    );
}

#[test]
fn externally_held_view_keeps_anchor_capacity_after_lease_expiry() {
    let mut db = Db::new();
    db.configure_view_accounting(100_000);
    let clock = Arc::new(FakeClock::default());
    let config = ViewConfig {
        handoff_slots: 1,
        anchors: 1,
        poll_interval: Duration::from_millis(1),
    };
    let (catalog, mut publisher) =
        ViewCatalog::new(&Limits::default(), config, clock.clone()).unwrap();
    let session = SessionId([1; 16]);
    assert_eq!(
        publisher.try_publish(&db, session, 1, PublicationKind::InputReset),
        PublishOutcome::Queued
    );
    catalog.synchronize();
    let lease = catalog.acquire_latest(ClientId(1)).unwrap();
    let held = catalog.get(lease.id, lease.key).unwrap();
    clock.0.store(60_000, Ordering::SeqCst);
    assert_eq!(
        catalog.get(lease.id, lease.key).unwrap_err().kind,
        ErrorKind::LeaseExpired
    );
    assert_eq!(
        publisher.try_publish(&db, session, 1, PublicationKind::Accepted),
        PublishOutcome::ResourceExhausted
    );
    assert_eq!(
        catalog.acquire_latest(ClientId(2)).unwrap_err().kind,
        ErrorKind::Unavailable
    );
    assert_eq!(held.key().epoch, 0);
}

#[test]
fn invalid_construction_does_not_accept_mutated_limits() {
    let limits = Limits {
        lease_idle_ms: 0,
        ..Limits::default()
    };
    let config = ViewConfig {
        handoff_slots: 1,
        anchors: 1,
        poll_interval: Duration::from_millis(1),
    };
    assert!(
        matches!(ViewCatalog::new(&limits, config, Arc::new(FakeClock::default())), Err(e) if e.kind == ErrorKind::InvalidParams)
    );
}

#[test]
#[allow(
    clippy::disallowed_methods,
    reason = "the joined thread exercises a concurrent weak upgrade"
)]
fn weak_holder_keeps_wrapper_and_snapshot_charged_until_released() {
    let mut db = Db::new();
    db.configure_view_accounting(100_000);
    let config = ViewConfig {
        handoff_slots: 1,
        anchors: 1,
        poll_interval: Duration::from_millis(1),
    };
    let (catalog, mut publisher) =
        ViewCatalog::new(&Limits::default(), config, Arc::new(FakeClock::default())).unwrap();
    let session = SessionId([1; 16]);
    assert_eq!(
        publisher.try_publish(&db, session, 1, PublicationKind::InputReset),
        PublishOutcome::Queued
    );
    catalog.synchronize();
    let lease = catalog.acquire_latest(ClientId(1)).unwrap();
    let held = catalog.get(lease.id, lease.key).unwrap();
    let weak = Arc::downgrade(&held);
    drop(held);
    catalog.release(lease.id).unwrap();
    assert_eq!(
        publisher.try_publish(&db, session, 1, PublicationKind::Accepted),
        PublishOutcome::ResourceExhausted
    );
    let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel(0);
    let (release_tx, release_rx) = std::sync::mpsc::sync_channel(0);
    let racing_weak = weak.clone();
    let thread = std::thread::spawn(move || {
        let upgraded = racing_weak.upgrade();
        ready_tx.send(upgraded.is_some()).unwrap();
        if let Some(upgraded) = upgraded {
            release_rx.recv().unwrap();
            drop(upgraded);
        }
    });
    assert!(
        ready_rx.recv().unwrap(),
        "weak upgrade must retain the view"
    );
    catalog.synchronize();
    assert_eq!(
        publisher.try_publish(&db, session, 1, PublicationKind::Accepted),
        PublishOutcome::ResourceExhausted
    );
    release_tx.send(()).unwrap();
    thread.join().unwrap();
    catalog.synchronize();
    assert!(
        weak.upgrade().is_some(),
        "weak holder keeps the allocation charged"
    );
    drop(weak);
    catalog.synchronize();
    assert_eq!(
        publisher.try_publish(&db, session, 1, PublicationKind::Accepted),
        PublishOutcome::Queued
    );
    catalog.synchronize();
    assert!(catalog.acquire_latest(ClientId(2)).is_ok());
}

#[test]
fn oversized_baseline_refuses_without_changing_epoch_or_history() {
    let mut db = Db::new();
    db.configure_view_accounting(100_000);
    let mut txn = db.begin();
    txn.add_module(&"large".repeat(100_000));
    let _ = txn.commit("large module");
    let epoch = db.snapshot().epoch;
    let history = db.history().len();
    let limits = Limits {
        view_bytes: 16_384,
        ..Limits::default()
    };
    let config = ViewConfig {
        handoff_slots: 1,
        anchors: 1,
        poll_interval: Duration::from_millis(1),
    };
    let (catalog, mut publisher) =
        ViewCatalog::new(&limits, config, Arc::new(FakeClock::default())).unwrap();
    assert_eq!(
        publisher.try_publish(&db, SessionId([1; 16]), 1, PublicationKind::InputReset),
        PublishOutcome::BaselineTooLarge
    );
    assert_eq!(
        catalog.acquire_latest(ClientId(1)).unwrap_err().kind,
        ErrorKind::Unavailable
    );
    assert_eq!(db.snapshot().epoch, epoch);
    assert_eq!(db.history().len(), history);
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "the local extension fixture and shutdown assertions belong together"
)]
fn worker_destroys_view_after_shutdown_and_external_release() {
    use sc_core::id::DpRegionId;
    use sc_db::accounting::{Accounting, AccountingError};
    use sc_db::checkpoint::{CheckpointError, sections::RawSection};
    use sc_db::ext::{ExtReader, Extension, ExtensionDef};
    use std::sync::mpsc;

    fn load(_: &ExtReader<'_>) -> Result<Arc<dyn Extension>, CheckpointError> {
        unreachable!()
    }
    static DEF: ExtensionDef = ExtensionDef {
        name: "drop_probe",
        about: "Drop probe.",
        sections: &[],
        load,
    };
    #[derive(Debug)]
    struct DropProbe(mpsc::Sender<String>, bool, bool);
    impl Drop for DropProbe {
        fn drop(&mut self) {
            let _ = self
                .0
                .send(std::thread::current().name().unwrap_or("").to_owned());
        }
    }
    impl Extension for DropProbe {
        fn def(&self) -> &'static ExtensionDef {
            &DEF
        }
        fn account_retained(&self, _: &mut Accounting) -> Result<(), AccountingError> {
            if self.2 {
                Err(AccountingError::Overflow)
            } else {
                Ok(())
            }
        }
        fn retained_is_immutable(&self) -> bool {
            self.1
        }
        fn sections(&self) -> Result<Vec<RawSection<'_>>, CheckpointError> {
            unreachable!()
        }
        fn content_eq(&self, _: &dyn Extension) -> bool {
            false
        }
        fn retag(&self, _: DpRegionId, _: Option<DpRegionId>) -> Option<Arc<dyn Extension>> {
            None
        }
        fn dp_region_modules(&self, _: DpRegionId) -> Vec<u32> {
            Vec::new()
        }
        fn dp_region_tag_end(&self) -> u32 {
            0
        }
    }
    let (send, receive) = mpsc::channel();
    let mut db = Db::new();
    db.configure_view_accounting(100_000);
    let mut txn = db.begin();
    txn.set_extension(Arc::new(DropProbe(send, true, false)))
        .unwrap();
    let _ = txn.commit("probe");
    let config = ViewConfig {
        handoff_slots: 1,
        anchors: 1,
        poll_interval: Duration::from_millis(1),
    };
    let (catalog, mut publisher) =
        ViewCatalog::new(&Limits::default(), config, Arc::new(FakeClock::default())).unwrap();
    assert_eq!(
        publisher.try_publish(&db, SessionId([1; 16]), 1, PublicationKind::InputReset),
        PublishOutcome::Queued
    );
    catalog.synchronize();
    let lease = catalog.acquire_latest(ClientId(1)).unwrap();
    let held = catalog.get(lease.id, lease.key).unwrap();
    drop(db);
    drop(publisher);
    catalog.synchronize();
    assert!(receive.try_recv().is_err());
    drop(held);
    assert_eq!(
        receive.recv_timeout(Duration::from_secs(5)).unwrap(),
        "view-reclamation"
    );

    let (send, _receive) = mpsc::channel();
    let mut unaccountable = Db::new();
    unaccountable.configure_view_accounting(100_000);
    let mut txn = unaccountable.begin();
    txn.set_extension(Arc::new(DropProbe(send, false, false)))
        .unwrap();
    let _ = txn.commit("unknown extension");
    let epoch = unaccountable.snapshot().epoch;
    let history = unaccountable.history().len();
    let (catalog, mut publisher) =
        ViewCatalog::new(&Limits::default(), config, Arc::new(FakeClock::default())).unwrap();
    assert_eq!(
        publisher.try_publish(
            &unaccountable,
            SessionId([1; 16]),
            1,
            PublicationKind::InputReset
        ),
        PublishOutcome::AccountingUnavailable(AccountingError::UnavailableExtension("drop_probe"))
    );
    assert_eq!(
        catalog.acquire_latest(ClientId(1)).unwrap_err().kind,
        ErrorKind::Unavailable
    );
    assert_eq!(unaccountable.snapshot().epoch, epoch);
    assert_eq!(unaccountable.history().len(), history);

    let (send, _receive) = mpsc::channel();
    let mut overflow = Db::new();
    overflow.configure_view_accounting(100_000);
    let mut txn = overflow.begin();
    txn.set_extension(Arc::new(DropProbe(send, true, true)))
        .unwrap();
    let _ = txn.commit("overflow extension");
    assert_eq!(
        publisher.try_publish(
            &overflow,
            SessionId([1; 16]),
            2,
            PublicationKind::InputReset
        ),
        PublishOutcome::AccountingUnavailable(AccountingError::Overflow)
    );
    assert_eq!(
        catalog.acquire_latest(ClientId(2)).unwrap_err().kind,
        ErrorKind::Unavailable
    );
}

#[test]
fn unknown_clock_retention_refuses_catalog_startup() {
    struct UnknownClock;
    impl Clock for UnknownClock {
        fn now(&self) -> Duration {
            Duration::ZERO
        }
    }
    let config = ViewConfig {
        handoff_slots: 1,
        anchors: 1,
        poll_interval: Duration::from_millis(1),
    };
    match ViewCatalog::new(&Limits::default(), config, Arc::new(UnknownClock)) {
        Err(error) => {
            assert_eq!(error.kind, ErrorKind::ResourceExhausted);
            assert!(error.message.contains("clock"));
        }
        Ok(_) => panic!("unaccountable clock accepted"),
    }
}

#[test]
fn oversized_clock_retention_refuses_catalog_startup() {
    struct LargeClock(Vec<u8>);
    impl Clock for LargeClock {
        fn now(&self) -> Duration {
            Duration::ZERO
        }
        fn retained_bytes(&self) -> Option<usize> {
            Some(self.0.capacity())
        }
    }
    let limits = Limits {
        view_bytes: 16_384,
        ..Limits::default()
    };
    let config = ViewConfig {
        handoff_slots: 1,
        anchors: 1,
        poll_interval: Duration::from_millis(1),
    };
    match ViewCatalog::new(&limits, config, Arc::new(LargeClock(vec![0; 100_000]))) {
        Err(error) => {
            assert_eq!(error.kind, ErrorKind::ResourceExhausted);
            assert!(error.message.contains("clock"));
        }
        Ok(_) => panic!("oversized clock accepted"),
    }
}

#[test]
fn clock_charge_includes_arc_alignment_padding() {
    #[repr(align(4096))]
    struct AlignedClock(u8);
    impl Clock for AlignedClock {
        fn now(&self) -> Duration {
            Duration::from_millis(u64::from(self.0))
        }
        fn retained_bytes(&self) -> Option<usize> {
            Some(0)
        }
    }
    let limits = Limits {
        view_bytes: 6_000,
        ..Limits::default()
    };
    let config = ViewConfig {
        handoff_slots: 1,
        anchors: 1,
        poll_interval: Duration::from_millis(1),
    };
    match ViewCatalog::new(&limits, config, Arc::new(AlignedClock(0))) {
        Err(error) => assert_eq!(error.kind, ErrorKind::ResourceExhausted),
        Ok(_) => panic!("aligned clock Arc exceeds the budget"),
    }
}

#[test]
fn overflowing_clock_bound_refuses_catalog_startup() {
    struct OverflowClock;
    impl Clock for OverflowClock {
        fn now(&self) -> Duration {
            Duration::ZERO
        }
        fn retained_bytes(&self) -> Option<usize> {
            Some(usize::MAX)
        }
    }
    let config = ViewConfig {
        handoff_slots: 1,
        anchors: 1,
        poll_interval: Duration::from_millis(1),
    };
    let clock = Arc::new(OverflowClock);
    let weak = Arc::downgrade(&clock);
    match ViewCatalog::new(&Limits::default(), config, clock.clone()) {
        Err(error) => {
            assert_eq!(error.kind, ErrorKind::ResourceExhausted);
            assert!(error.message.contains("clock") && error.message.contains("overflow"));
        }
        Ok(_) => panic!("overflowing clock accepted"),
    }
    assert_eq!(Arc::strong_count(&clock), 1);
    drop(clock);
    assert!(weak.upgrade().is_none());
}
