//! The view handoff checks a bound and clones an existing handle without allocating.
use sc_alloc_probe::Counting;
use sc_db::Db;

#[global_allocator]
static ALLOC: Counting = Counting::new();

#[test]
fn bound_and_capture_allocate_nothing() {
    let mut db = Db::new();
    db.configure_view_accounting(100_000);
    let mut txn = db.begin();
    txn.add_module("capture");
    let _ = txn.commit("capture");
    ALLOC.reset();
    let bound = db.view_bound();
    let view = db.capture_view();
    let bytes = ALLOC.total();
    assert!(bound.is_ok());
    assert_eq!(bytes, 0);
    assert_eq!(view.design.modules.len(), 1);
}

#[test]
fn source_identity_retains_exact_root_layout_until_last_token_drop() {
    let layout = sc_db::accounting::source_identity_retained_layout()
        .unwrap()
        .size();
    let (retained, measurement) = sc_alloc_probe::measure_peak(|| {
        let first = Db::new();
        let second = Db::new();
        let old = first.source_identity();
        let new = second.source_identity();
        assert!(!old.same_db(&new));
        drop(first);
        drop(second);
        let overlap = sc_alloc_probe::current_live_bytes().unwrap();
        drop(old);
        let one = sc_alloc_probe::current_live_bytes().unwrap();
        drop(new);
        (overlap, one)
    });
    assert!(measurement.valid, "{measurement:?}");
    assert_eq!(measurement.live_bytes, 0);
    assert_eq!(retained, (2 * layout, layout));
    println!(
        "SOURCE_IDENTITY retained_root={layout} replacement_overlap={} peak={} live={}",
        retained.0, measurement.peak_bytes, measurement.live_bytes
    );
}
