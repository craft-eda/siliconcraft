//! Admission precedes every owned hierarchy and source allocation.
use std::cell::Cell;

use craft_kernel::Job;
use sc_timing::source::build::{SourceAdmissionError, SourceBuildPlan, SourcePlanError};

#[global_allocator]
static ALLOC: craft_alloc_probe::Counting = craft_alloc_probe::Counting::new();

fn snapshot() -> craft_db::Snapshot {
    let mut db = craft_db::Db::new();
    let mut tx = db.begin();
    let top = tx.add_module("top");
    let sub = tx.add_module("sub");
    tx.set_top(Some(top))
        .unwrap_or_else(|e| panic!("fixture top: {e}"));
    tx.add_inst(
        craft_db::ROOT_SCOPE,
        "child",
        top,
        craft_db::MasterRef::Module(sub),
    )
    .unwrap_or_else(|e| panic!("fixture child: {e}"));
    let _ = tx.commit("source admission");
    db.snapshot()
}

#[test]
fn pre_cancelled_inspection_and_materialization_allocate_nothing() {
    let snap = snapshot();
    let job = Job::default();
    let plan = SourceBuildPlan::inspect(&snap, &job).unwrap();
    job.cancel();
    let ((), seen) = craft_alloc_probe::measure_peak(|| {
        assert!(matches!(
            SourceBuildPlan::inspect(&snap, &job),
            Err(SourcePlanError::Cancelled)
        ));
        assert!(matches!(
            plan.materialize(&job, |_| -> Result<(), ()> {
                panic!("cancelled plan admitted")
            }),
            Err(SourceAdmissionError::Cancelled)
        ));
    });
    assert!(seen.valid);
    assert_eq!(seen.peak_bytes, 0);
    assert_eq!(seen.live_bytes, 0);
}

#[test]
fn peak_minus_one_refuses_before_first_source_allocation() {
    let snap = snapshot();
    let job = Job::default();
    let plan = SourceBuildPlan::inspect(&snap, &job).unwrap();
    let required = plan.bounds().peak;
    let calls = Cell::new(0);
    let ((), seen) = craft_alloc_probe::measure_peak(|| {
        let result = plan.materialize(&job, |bytes| {
            calls.set(calls.get() + 1);
            assert_eq!(bytes, required);
            Err::<(), _>((bytes, required - 1))
        });
        assert!(
            matches!(result, Err(SourceAdmissionError::Refused((a,b))) if a == required && b + 1 == required)
        );
    });
    assert_eq!(calls.get(), 1);
    assert!(seen.valid);
    assert_eq!(seen.peak_bytes, 0);
    assert_eq!(seen.live_bytes, 0);
}
