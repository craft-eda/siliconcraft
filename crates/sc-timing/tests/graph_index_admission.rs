//! The graph prefix admits its complete backing before construction.
use craft_kernel::Job;
use sc_timing::graph::index_build::{
    GraphIndexAdmissionError, GraphIndexPlan, GraphIndexPlanError,
};
use sc_timing::source::{build::SourceBuildPlan, input_build::InputBuildPlan};
use std::cell::Cell;

#[global_allocator]
static ALLOC: craft_alloc_probe::Counting = craft_alloc_probe::Counting::new();

fn snapshot(ports: usize) -> craft_db::Snapshot {
    let mut db = craft_db::Db::new();
    let mut tx = db.begin();
    let top = tx.add_module("top");
    tx.set_top(Some(top))
        .unwrap_or_else(|e| panic!("fixture: {e:?}"));
    tx.set_libs(craft_db::LibSet {
        corner: String::new(),
        libs: Vec::new(),
    })
    .unwrap_or_else(|e| panic!("fixture: {e:?}"));
    for i in 0..ports {
        tx.add_port(top, &format!("port{i}"), None, craft_db::PortDir::Output)
            .unwrap_or_else(|e| panic!("fixture: {e:?}"));
    }
    let _ = tx.commit("graph index admission");
    db.snapshot()
}

#[test]
fn refusal_and_pre_cancel_have_zero_owned_allocations_and_no_work() {
    let snap = snapshot(0);
    let upstream = Job::default();
    let prepared = SourceBuildPlan::inspect(&snap, &upstream)
        .unwrap_or_else(|e| panic!("fixture: {e:?}"))
        .materialize(&upstream, |_| Ok::<_, ()>(()))
        .unwrap_or_else(|e| panic!("fixture: {e:?}"));
    let pair = InputBuildPlan::inspect(&prepared, &upstream)
        .unwrap_or_else(|e| panic!("fixture: {e:?}"))
        .materialize(&upstream, |_| Ok::<_, ()>(()))
        .unwrap_or_else(|e| panic!("fixture: {e:?}"));
    assert!(pair.outcome().is_ok());
    let job = Job::new(Some(0));
    job.set_total(71);
    let calls = Cell::new(0);
    let ((), seen) = craft_alloc_probe::measure_peak(|| {
        let plan =
            GraphIndexPlan::inspect(&pair, &job).unwrap_or_else(|e| panic!("inspect: {e:?}"));
        let bound = plan.bounds();
        assert_eq!(
            (bound.source_ids, bound.positions, bound.cell_pairs),
            (0, 0, 0)
        );
        assert!(bound.error_text >= "job cancelled".len());
        assert!(matches!(plan.materialize(&job, |n| {
            calls.set(calls.get() + 1);
            assert_eq!(n, bound.peak);
            Err::<(), _>((n, n - 1))
        }), Err(GraphIndexAdmissionError::Refused((a, b))) if a == b + 1));
        let plan =
            GraphIndexPlan::inspect(&pair, &job).unwrap_or_else(|e| panic!("inspect: {e:?}"));
        job.cancel();
        assert!(matches!(
            GraphIndexPlan::inspect(&pair, &job),
            Err(GraphIndexPlanError::Cancelled)
        ));
        assert!(matches!(
            plan.materialize(&job, |_| -> Result<(), ()> {
                panic!("pre-cancel callback")
            }),
            Err(GraphIndexAdmissionError::Cancelled)
        ));
    });
    assert_eq!(calls.get(), 1);
    assert!(seen.valid);
    assert_eq!((seen.peak_bytes, seen.live_bytes), (0, 0));
    assert_eq!((job.progress().done, job.progress().total), (0, 71));
}

#[test]
fn nonempty_peak_minus_one_refuses_before_source_ids_and_guard_sees_no_payload() {
    let snap = snapshot(3);
    let upstream = Job::default();
    let source = SourceBuildPlan::inspect(&snap, &upstream)
        .unwrap_or_else(|e| panic!("fixture: {e:?}"))
        .materialize(&upstream, |_| Ok::<_, ()>(()))
        .unwrap_or_else(|e| panic!("fixture: {e:?}"));
    let pair = InputBuildPlan::inspect(&source, &upstream)
        .unwrap_or_else(|e| panic!("fixture: {e:?}"))
        .materialize(&upstream, |_| Ok::<_, ()>(()))
        .unwrap_or_else(|e| panic!("fixture: {e:?}"));
    let job = Job::new(Some(0));
    let calls = Cell::new(0);
    let ((), seen) = craft_alloc_probe::measure_peak(|| {
        let plan =
            GraphIndexPlan::inspect(&pair, &job).unwrap_or_else(|e| panic!("inspect: {e:?}"));
        let b = plan.bounds();
        assert_eq!((b.source_ids, b.positions, b.cell_pairs), (12, 12, 0));
        assert!(matches!(plan.materialize(&job, |n| {
            calls.set(calls.get()+1);
            Err::<(),_>((n,n-1))
        }),Err(GraphIndexAdmissionError::Refused((a,b))) if a==b+1));
    });
    assert!(seen.valid);
    assert_eq!((seen.peak_bytes, seen.live_bytes), (0, 0));
    assert_eq!(calls.get(), 1);
    assert_eq!(job.progress().done, 0);
}
