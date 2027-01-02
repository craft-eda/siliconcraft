use craft_alloc_probe::{
    Counting,
    process::{self, Phase},
};
use std::sync::{Arc, Barrier, Mutex};

#[global_allocator]
static ALLOC: Counting = Counting::new();
fn take<T>(value: std::sync::LockResult<T>) -> T {
    match value {
        Ok(value) => value,
        Err(error) => panic!("fixture mutex poisoned: {error}"),
    }
}

// A missed worker hook or ownership attributed to the freeing thread breaks this.
fn worker_alloc_free_on_parent_and_reverse_with_empty_nesting() {
    let barrier = Arc::new(Barrier::new(2));
    let slot = Arc::new(Mutex::new(None));
    drop(take(slot.lock()));
    let worker_barrier = Arc::clone(&barrier);
    let worker_slot = Arc::clone(&slot);
    #[allow(
        clippy::disallowed_methods,
        reason = "isolated cross-thread allocator fixture with an explicit join"
    )]
    let worker = std::thread::spawn(move || {
        worker_barrier.wait(); // Bootstrap and synchronization fixtures are ready.
        worker_barrier.wait();
        {
            let _phase = process::phase(Phase::Prepare);
            *take(worker_slot.lock()) = Some(Box::new([7u8; 137]));
        }
        worker_barrier.wait();
        worker_barrier.wait();
        drop(take(worker_slot.lock()).take());
        worker_barrier.wait();
        worker_barrier.wait(); // Fixture destruction stays outside the window.
    });
    barrier.wait();
    let mut observed = 0;
    let measured = process::measure(|| {
        let _phase = process::phase(Phase::Prepare);
        barrier.wait();
        barrier.wait();
        observed = process::snapshot().task_live_bytes;
        drop(take(slot.lock()).take());
        *take(slot.lock()) = Some(Box::new([8u8; 137]));
        barrier.wait();
        barrier.wait();
    });
    barrier.wait();
    assert!(worker.join().is_ok());
    assert!(measured.valid(), "{measured:?}");
    assert_eq!(observed, 137);
    assert_eq!(measured.snapshot.task_peak_bytes, 137);
    assert_eq!(measured.snapshot.task_live_bytes, 0);
    let outer = process::measure(|| {
        let _ = process::measure(|| {});
    });
    assert!(outer.snapshot.invalid.contains(process::Invalid::Nested));
    let outer = process::measure(|| {
        let _ = craft_alloc_probe::measure_peak(|| {});
    });
    assert!(!outer.valid());
    let ((), outer) = craft_alloc_probe::measure_peak(|| {
        let _ = process::measure(|| {});
    });
    assert!(!outer.valid);
}

fn concurrent_hooks_and_snapshots_do_not_allocate_instrumentation_backing() {
    let barrier = Arc::new(Barrier::new(9));
    let mut workers = Vec::with_capacity(8);
    for _ in 0..8 {
        let barrier = Arc::clone(&barrier);
        #[allow(
            clippy::disallowed_methods,
            reason = "fixed eight-worker allocator contention fixture; all workers joined"
        )]
        let worker = std::thread::spawn(move || {
            barrier.wait();
            barrier.wait();
            let _phase = process::phase(Phase::Prepare);
            let value = Box::new([9u8; 137]);
            std::hint::black_box(&value);
            barrier.wait();
            barrier.wait();
            drop(value);
            barrier.wait();
            barrier.wait();
        });
        workers.push(worker);
    }
    barrier.wait();
    let mut live = 0;
    let measurement = process::measure(|| {
        barrier.wait();
        barrier.wait();
        live = process::snapshot().task_live_bytes;
        barrier.wait();
        barrier.wait();
    });
    barrier.wait();
    for worker in workers {
        assert!(worker.join().is_ok());
    }
    assert!(measurement.valid(), "{measurement:?}");
    assert_eq!(live, 1096);
    assert_eq!(measurement.snapshot.task_peak_bytes, 1096);
    assert_eq!(
        measurement.snapshot.phases[Phase::Prepare as usize].allocation_attempts,
        8
    );
    assert_eq!(measurement.snapshot.maximum_simultaneous_layouts, 8);
}

fn main() {
    std::process::exit(craft_alloc_probe::harness::run(&[
        (
            "worker_alloc_free_on_parent_and_reverse_with_empty_nesting",
            worker_alloc_free_on_parent_and_reverse_with_empty_nesting,
        ),
        (
            "concurrent_hooks_and_snapshots_do_not_allocate_instrumentation_backing",
            concurrent_hooks_and_snapshots_do_not_allocate_instrumentation_backing,
        ),
    ]));
}
