use std::cell::Cell;

use craft_db::LibSet;
use craft_kernel::Job;
use sc_timing::delay::{PackedAdmissionError, PackedBuildPlan, PackedPlanError};

#[global_allocator]
static ALLOC: craft_alloc_probe::Counting = craft_alloc_probe::Counting::new();

fn empty() -> LibSet {
    LibSet {
        corner: String::new(),
        libs: Vec::new(),
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Refused {
    required: usize,
    available: usize,
}

struct Credit<'a> {
    used: &'a Cell<usize>,
}
impl Drop for Credit<'_> {
    fn drop(&mut self) {
        self.used.set(0);
    }
}

#[test]
fn cancelled_inspection_is_allocation_free_and_never_admits() {
    let libs = empty();
    let job = Job::default();
    job.cancel();
    let ((), seen) = craft_alloc_probe::measure_peak(|| {
        assert!(matches!(
            PackedBuildPlan::inspect(&libs, &job),
            Err(PackedPlanError::Cancelled)
        ));
    });
    assert!(seen.valid);
    assert_eq!(seen.peak_bytes, 0);
    assert_eq!(seen.live_bytes, 0);
}

#[test]
fn one_byte_below_peak_refuses_before_first_packed_allocation() {
    let libs = empty();
    let job = Job::default();
    let plan = PackedBuildPlan::inspect(&libs, &job).unwrap();
    let required = plan.bounds().peak;
    let available = required - 1;
    let calls = Cell::new(0);
    let ((), seen) = craft_alloc_probe::measure_peak(|| {
        let result = plan.materialize(&job, |requested| {
            calls.set(calls.get() + 1);
            assert_eq!(requested, required);
            Err::<(), _>(Refused {
                required: requested,
                available,
            })
        });
        assert!(
            matches!(result, Err(PackedAdmissionError::Refused(Refused { required: n, available: a })) if n == required && a == available)
        );
    });
    assert_eq!(calls.get(), 1);
    assert!(seen.valid);
    assert_eq!(seen.peak_bytes, 0);
    assert_eq!(seen.live_bytes, 0);
}

#[test]
fn result_retains_full_peak_credit_while_outcome_is_borrowed() {
    let libs = empty();
    let job = Job::default();
    let plan = PackedBuildPlan::inspect(&libs, &job).unwrap();
    let bounds = plan.bounds();
    let used = Cell::new(0);
    let ((), seen) = craft_alloc_probe::measure_peak(|| {
        let admitted = plan
            .materialize(&job, |requested| {
                used.set(requested);
                Ok::<_, ()>(Credit { used: &used })
            })
            .unwrap();
        let (packed, notes) = admitted.outcome().unwrap();
        assert_eq!(packed.cells, []);
        assert_eq!(notes, []);
        assert_eq!(used.get(), bounds.peak);
        assert!(admitted.retained_bytes() <= bounds.retained);
        drop(admitted);
        assert_eq!(used.get(), 0);
    });
    assert!(seen.valid);
    assert_eq!(seen.live_bytes, 0);
    assert!(seen.peak_bytes <= bounds.peak);
}

#[test]
fn cancellation_after_inspection_skips_admission_and_allocations() {
    let libs = empty();
    let job = Job::default();
    let plan = PackedBuildPlan::inspect(&libs, &job).unwrap();
    job.cancel();
    let ((), seen) = craft_alloc_probe::measure_peak(|| {
        let result = plan.materialize(&job, |_| -> Result<(), ()> {
            panic!("cancelled plan admitted");
        });
        assert!(matches!(result, Err(PackedAdmissionError::Cancelled)));
    });
    assert!(seen.valid);
    assert_eq!(seen.peak_bytes, 0);
    assert_eq!(seen.live_bytes, 0);
}
