//! Paired admission refusals and fixed charge failures allocate nothing.
use craft_kernel::{Job, JobChargeError};
use sc_timing::source::build::SourceBuildPlan;
use sc_timing::source::input_build::{InputAdmissionError, InputBuildPlan, InputPlanError};
use std::cell::Cell;

#[global_allocator]
static ALLOC: craft_alloc_probe::Counting = craft_alloc_probe::Counting::new();

fn snapshot(with_library: bool) -> craft_db::Snapshot {
    let mut db = craft_db::Db::new();
    let mut tx = db.begin();
    let top = tx.add_module("top");
    tx.set_top(Some(top))
        .unwrap_or_else(|e| panic!("fixture construction: {e:?}"));
    if with_library {
        tx.set_libs(craft_db::LibSet {
            corner: String::new(),
            libs: Vec::new(),
        })
        .unwrap_or_else(|e| panic!("fixture construction: {e:?}"));
    }
    let _ = tx.commit("input admission");
    db.snapshot()
}

#[test]
fn paired_pre_cancel_refusal_and_missing_library_allocate_nothing() {
    let snap = snapshot(true);
    let absent = snapshot(false);
    let job = Job::default();
    let prepared = SourceBuildPlan::inspect(&snap, &job)
        .unwrap_or_else(|e| panic!("fixture construction: {e:?}"))
        .materialize(&job, |_| Ok::<_, ()>(()))
        .unwrap_or_else(|e| panic!("fixture construction: {e:?}"));
    let missing = SourceBuildPlan::inspect(&absent, &job)
        .unwrap_or_else(|e| panic!("fixture construction: {e:?}"))
        .materialize(&job, |_| Ok::<_, ()>(()))
        .unwrap_or_else(|e| panic!("fixture construction: {e:?}"));
    let calls = Cell::new(0);
    let ((), seen) = craft_alloc_probe::measure_peak(|| {
        assert!(matches!(
            InputBuildPlan::inspect(&missing, &job),
            Err(InputPlanError::MissingLibrary)
        ));
        let plan = InputBuildPlan::inspect(&prepared, &job)
            .unwrap_or_else(|e| panic!("fixture construction: {e:?}"));
        let required = plan.bounds().peak;
        assert!(matches!(plan.materialize(&job, |n| {
            calls.set(calls.get()+1);
            assert_eq!(n,required);
            Err::<(),_>((n,n-1))
        }),Err(InputAdmissionError::Refused((a,b))) if a == b+1));
        let plan = InputBuildPlan::inspect(&prepared, &job)
            .unwrap_or_else(|e| panic!("fixture construction: {e:?}"));
        job.cancel();
        assert!(matches!(
            InputBuildPlan::inspect(&prepared, &job),
            Err(InputPlanError::Cancelled)
        ));
        assert!(matches!(
            plan.materialize(&job, |_| -> Result<(), ()> {
                panic!("cancelled admission")
            }),
            Err(InputAdmissionError::Cancelled)
        ));
    });
    assert_eq!(calls.get(), 1);
    assert!(seen.valid);
    assert_eq!(seen.peak_bytes, 0);
    assert_eq!(seen.live_bytes, 0);
}

#[test]
fn fixed_charge_success_budget_and_cancel_allocate_nothing() {
    let job = Job::new(Some(1));
    let ((), seen) = craft_alloc_probe::measure_peak(|| {
        assert_eq!(job.charge_checked(1), Ok(()));
        assert_eq!(job.charge_checked(1), Err(JobChargeError::Budget));
        job.cancel();
        assert_eq!(job.charge_checked(1), Err(JobChargeError::Cancelled));
    });
    assert!(seen.valid);
    assert_eq!(seen.peak_bytes, 0);
    assert_eq!(seen.live_bytes, 0);
    assert_eq!(job.progress().done, 2);
}
