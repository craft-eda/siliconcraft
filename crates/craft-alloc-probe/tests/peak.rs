use craft_alloc_probe::{Counting, measure_peak};

#[test]
fn active_live_bytes_are_available_only_in_a_valid_window() {
    assert_eq!(craft_alloc_probe::current_live_bytes(), None);
    let ((), valid) = measure_peak(|| {
        assert_eq!(craft_alloc_probe::current_live_bytes(), Some(0));
        let value = std::hint::black_box(Box::new(7u64));
        assert_eq!(craft_alloc_probe::current_live_bytes(), Some(8));
        drop(value);
        assert_eq!(craft_alloc_probe::current_live_bytes(), Some(0));
        let _ = measure_peak(|| {});
        assert_eq!(craft_alloc_probe::current_live_bytes(), None);
    });
    assert!(!valid.valid);
    assert_eq!(craft_alloc_probe::current_live_bytes(), None);
}

#[global_allocator]
static ALLOC: Counting = Counting::new();

#[test]
fn peak_counts_reallocation_overlap_and_rejects_untracked_frees() {
    let ((), measurement) = measure_peak(|| {
        let mut values = Vec::<u64>::with_capacity(4);
        values.extend(0..4);
        values.reserve_exact(4);
        std::hint::black_box(&values);
    });
    assert!(measurement.valid);
    // A realloc can retain the old 32-byte allocation while requesting 64.
    assert_eq!(measurement.peak_bytes, 96);
    assert_eq!(measurement.live_bytes, 0);
    let outside = Box::new(7u64);
    let ((), invalid) = measure_peak(|| drop(outside));
    assert!(!invalid.valid);
    let (escaped, invalid) = measure_peak(|| Box::new(9u64));
    assert!(!invalid.valid);
    assert_eq!(invalid.live_bytes, 8);
    drop(escaped);
}

#[test]
fn nesting_capacity_and_unwinding_cannot_report_valid_measurements() {
    let ((), outer) = measure_peak(|| {
        let ((), inner) = measure_peak(|| {});
        assert!(!inner.valid);
    });
    assert!(!outer.valid);
    let mut boxes = Vec::with_capacity(8193);
    let ((), full) = measure_peak(|| {
        for i in 0..8193 {
            boxes.push(Box::new(i));
        }
        boxes.clear();
    });
    assert!(!full.valid);
    let _ = std::panic::catch_unwind(|| measure_peak(|| panic!("measurement abort")));
    let ((), fresh) = measure_peak(|| {
        let value = Box::new(1u64);
        std::hint::black_box(&value);
    });
    assert!(fresh.valid);
    assert_eq!(fresh.peak_bytes, 8);
}
