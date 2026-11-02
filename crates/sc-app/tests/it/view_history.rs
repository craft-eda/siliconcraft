#![allow(clippy::unwrap_used, reason = "exact frozen-journal fixtures")]
use sc_app::view::{
    ClientId, Clock, PublicationKind, PublishOutcome, SystemClock, ViewCatalog, ViewConfig,
    ViewPublisher, history, metadata::FrozenMetadataPolicy,
};
use sc_db::Db;
use sc_kernel::Job;
use sc_view::{
    SessionId,
    error::ErrorKind,
    limits::Limits,
    request::{Cursor, HistoryQuery},
};
use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

fn db() -> Db {
    let mut db = Db::new();
    db.configure_view_accounting(100_000);
    let mut tx = db.begin();
    tx.add_module("a");
    assert_eq!(tx.commit("first").epoch.0, 1);
    let mut tx = db.begin();
    tx.add_module("b");
    assert_eq!(tx.commit("second").epoch.0, 2);
    db.undo().unwrap();
    db
}
fn fixture(db: &Db, clock: Arc<dyn Clock>) -> (ViewCatalog, ViewPublisher, HistoryQuery) {
    let limits = Limits::default();
    let (catalog, mut publisher) = ViewCatalog::new_with_metadata(
        &limits,
        ViewConfig {
            handoff_slots: 2,
            anchors: 4,
            poll_interval: Duration::from_millis(1),
        },
        clock,
        FrozenMetadataPolicy::from_limits(&limits, 100_000).unwrap(),
        None,
    )
    .unwrap();
    assert_eq!(
        publisher.try_publish_metadata(db, SessionId([0xab; 16]), 1, PublicationKind::Accepted),
        PublishOutcome::Queued
    );
    catalog.synchronize();
    let lease = catalog.acquire_latest(ClientId(1)).unwrap();
    let query = HistoryQuery {
        lease: lease.id,
        key: lease.key,
        limit: 1,
        cursor: None,
    };
    (catalog, publisher, query)
}
#[test]
fn history_cursor_cannot_cross_same_key_leases() {
    let (catalog, _publisher, mut q) = fixture(&db(), Arc::new(SystemClock::default()));
    let limits = Limits::default();
    let first = history::query(&catalog, &q, &limits, &Job::new(None)).unwrap();
    let token = first.next.as_ref().unwrap().0.clone();
    assert_eq!(token.len(), 129);
    assert_eq!(&token[..33], "jabababababababababababababababab");
    assert_eq!(&token[105..], "000000010000000000000001");
    q.cursor = first.next.clone();
    let other = catalog.acquire_latest(ClientId(2)).unwrap();
    assert_eq!(other.key, q.key);
    let changed = HistoryQuery {
        lease: other.id,
        ..q.clone()
    };
    let error = history::query(&catalog, &changed, &limits, &Job::new(None)).unwrap_err();
    assert_eq!(error.kind, ErrorKind::InvalidParams);
    assert!(error.message.contains("history cursor"));
    for position in [0, 1, 33, 49, 57, 73, 89, 105, 113] {
        let mut bytes = token.as_bytes().to_vec();
        bytes[position] = if bytes[position] == b'0' { b'1' } else { b'0' };
        let changed = HistoryQuery {
            cursor: Some(Cursor(String::from_utf8(bytes).unwrap())),
            ..q.clone()
        };
        let error = history::query(&catalog, &changed, &limits, &Job::new(None)).unwrap_err();
        assert_eq!(error.kind, ErrorKind::InvalidParams);
        assert!(error.message.contains("history cursor"));
    }
    for invalid in [
        token[..128].to_owned(),
        format!("{token}0"),
        token.to_uppercase(),
        format!("j{}", token[1..].to_uppercase()),
        format!("{}0000000000000000", &token[..113]),
        format!("{}0000000000000002", &token[..113]),
        format!("{}ffffffffffffffff", &token[..113]),
        format!("{}000000020000000000000001", &token[..105]),
    ] {
        let changed = HistoryQuery {
            limit: if invalid[105..113] == *"00000002" {
                2
            } else {
                1
            },
            cursor: Some(Cursor(invalid)),
            ..q.clone()
        };
        let error = history::query(&catalog, &changed, &limits, &Job::new(None)).unwrap_err();
        assert_eq!(error.kind, ErrorKind::InvalidParams);
        assert!(error.message.contains("history cursor"));
    }
    let second = history::query(&catalog, &q, &limits, &Job::new(None)).unwrap();
    assert_eq!(
        (
            second.data[0].label.as_str(),
            second.data[0].epoch,
            second.data[0].applied
        ),
        ("second", 2, false)
    );
    assert_eq!((second.truncated, second.next.as_ref()), (false, None));
}
#[test]
fn history_query_credit_work_and_cursor_limits_are_explicit() {
    let (catalog, _publisher, q) = fixture(&db(), Arc::new(SystemClock::default()));
    let limits = Limits::default();
    let budget = catalog.budget();
    let before = budget.available_bytes();
    let first = history::query(&catalog, &q, &limits, &Job::new(None)).unwrap();
    let charge = before - budget.available_bytes();
    let fixed =
        std::mem::size_of::<sc_view::response::QueryResult<Vec<sc_view::response::HistoryEntry>>>();
    let row = std::mem::size_of::<sc_view::response::HistoryEntry>();
    assert_eq!(charge, fixed + row + 5 + 129);
    assert_eq!(first.data.capacity(), 1);
    assert_eq!(first.data[0].label.capacity(), 5);
    assert_eq!(first.next.as_ref().unwrap().0.capacity(), 129);
    let remaining = budget.available_bytes();
    let held = budget.reserve(remaining - (charge - 1)).unwrap();
    let error = history::query(&catalog, &q, &limits, &Job::new(None)).unwrap_err();
    assert_eq!(error.kind, ErrorKind::ResourceExhausted);
    assert_eq!(error.message, "view byte budget exhausted");
    drop(held);
    let held = budget.reserve(remaining - charge).unwrap();
    let exact = history::query(&catalog, &q, &limits, &Job::new(None)).unwrap();
    assert_eq!(budget.available_bytes(), 0);
    drop(exact);
    drop(held);
    drop(first);
    assert_eq!(budget.available_bytes(), before);
    let error = history::query(&catalog, &q, &limits, &Job::new(Some(0))).unwrap_err();
    assert_eq!(
        (error.kind, error.message.as_str()),
        (ErrorKind::ResourceExhausted, "view query work exhausted")
    );
    let cancelled = Job::new(None);
    cancelled.cancel();
    let error = history::query(&catalog, &q, &limits, &cancelled).unwrap_err();
    assert_eq!(
        (error.kind, error.message.as_str()),
        (ErrorKind::Cancelled, "view query cancelled")
    );
    let small = Limits {
        string_bytes: 128,
        ..limits
    };
    let error = history::query(&catalog, &q, &small, &Job::new(None)).unwrap_err();
    assert_eq!(
        (error.kind, error.message.as_str()),
        (
            ErrorKind::ResourceExhausted,
            "history cursor exceeds string limit"
        )
    );
    eprintln!("history backend fixed={fixed} row={row} complete_page_credit={charge}");
}
#[test]
fn history_captured_empty_is_distinct_from_not_captured() {
    let mut empty = Db::new();
    empty.configure_view_accounting(100_000);
    let (catalog, mut publisher, q) = fixture(&empty, Arc::new(SystemClock::default()));
    let page = history::query(&catalog, &q, &Limits::default(), &Job::new(None)).unwrap();
    assert_eq!(page.data, Vec::<sc_view::response::HistoryEntry>::new());
    assert!(!page.truncated && page.next.is_none());
    drop(page);
    assert_eq!(
        publisher.try_publish(&empty, SessionId([7; 16]), 1, PublicationKind::Accepted),
        PublishOutcome::Queued
    );
    catalog.synchronize();
    let lease = catalog.acquire_latest(ClientId(2)).unwrap();
    let uncaptured = HistoryQuery {
        lease: lease.id,
        key: lease.key,
        ..q
    };
    let error =
        history::query(&catalog, &uncaptured, &Limits::default(), &Job::new(None)).unwrap_err();
    assert_eq!(
        (error.kind, error.message.as_str()),
        (ErrorKind::Unavailable, "history metadata was not captured")
    );
}
#[derive(Default)]
struct TestClock(AtomicU64);
impl Clock for TestClock {
    fn now(&self) -> Duration {
        Duration::from_millis(self.0.load(Ordering::SeqCst))
    }
    fn retained_bytes(&self) -> Option<usize> {
        Some(0)
    }
}
#[test]
fn history_lease_lifetimes_remain_authoritative() {
    for case in 0..3 {
        let clock = Arc::new(TestClock::default());
        let (catalog, _publisher, q) = fixture(&db(), clock.clone());
        let first = history::query(&catalog, &q, &Limits::default(), &Job::new(None)).unwrap();
        let next = HistoryQuery {
            cursor: first.next.clone(),
            ..q
        };
        match case {
            0 => catalog.release(next.lease).unwrap(),
            1 => catalog.disconnect(ClientId(1)),
            _ => clock
                .0
                .store(Limits::default().lease_idle_ms + 1, Ordering::SeqCst),
        }
        let error =
            history::query(&catalog, &next, &Limits::default(), &Job::new(None)).unwrap_err();
        assert_eq!(error.kind, ErrorKind::LeaseExpired);
        assert!(error.message.contains("lease"));
        assert_eq!(first.data[0].label, "first");
    }
}
