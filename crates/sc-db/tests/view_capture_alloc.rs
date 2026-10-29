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
