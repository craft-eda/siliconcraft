//! A separate process keeps `RandomState`'s first call out of the Rust test harness.
use std::alloc::Layout;
use std::collections::HashMap;
use std::mem::{align_of, size_of};

use craft_db::library::{FittedDelay, Nldm};
use sc_timing::delay::{ArcRec, CellRec, PinRec, TableRef};

#[global_allocator]
static ALLOC: craft_alloc_probe::Counting = craft_alloc_probe::Counting::new();

fn predicted<T>(entries: usize, group: usize) -> usize {
    if entries == 0 {
        return 0;
    }
    let buckets = if entries < 4 {
        4
    } else if entries < 8 {
        8
    } else if entries < 15 {
        16
    } else {
        (entries * 8 / 7).next_power_of_two()
    };
    let align = align_of::<T>().max(group);
    let offset = (size_of::<T>() * buckets + align - 1) & !(align - 1);
    Layout::from_size_align(offset + buckets + group, align)
        .unwrap_or_else(|e| panic!("fixture layout: {e}"))
        .size()
}

fn map<K: Eq + std::hash::Hash, V: Default>(entries: usize, key: impl Fn(usize) -> K) -> usize {
    let mut after_reserve = 0;
    let ((), observed) = craft_alloc_probe::measure_peak(|| {
        let mut map: HashMap<K, V> = HashMap::new();
        map.try_reserve(entries)
            .unwrap_or_else(|e| panic!("fixture reserve: {e}"));
        after_reserve = ALLOC.total();
        for i in 0..entries {
            map.insert(key(i), V::default());
        }
        assert_eq!(
            ALLOC.total(),
            after_reserve,
            "insert allocated at {entries}"
        );
        assert_eq!(map.len(), entries);
        drop(map);
    });
    assert!(
        observed.valid,
        "invalid allocation window at {entries}: {observed:?}"
    );
    assert_eq!(observed.live_bytes, 0);
    let eight = predicted::<(K, V)>(entries, 8);
    let sixteen = predicted::<(K, V)>(entries, 16);
    assert!(
        observed.peak_bytes == eight || observed.peak_bytes == sixteen,
        "layout at {entries}: {observed:?}, group8={eight}, group16={sixteen}"
    );
    let bound = craft_db::accounting::fresh_hash_map_layout::<K, V>(entries)
        .unwrap_or_else(|e| panic!("fixture bound: {e}"));
    assert!(
        observed.peak_bytes <= bound.size(),
        "requested layout exceeds admission at {entries}: observed={} bound={}",
        observed.peak_bytes,
        bound.size()
    );
    observed.peak_bytes
}

fn vector<T>(capacity: usize) {
    let layout = craft_db::accounting::fresh_vec_layout::<T>(capacity)
        .unwrap_or_else(|e| panic!("fixture vector layout: {e}"));
    let ((), observed) = craft_alloc_probe::measure_peak(|| {
        let mut vector = Vec::<T>::new();
        vector
            .try_reserve_exact(capacity)
            .unwrap_or_else(|e| panic!("fixture vector reserve: {e}"));
        assert_eq!(vector.capacity(), capacity);
        std::hint::black_box(&vector);
        drop(vector);
    });
    assert!(observed.valid);
    assert_eq!(observed.live_bytes, 0);
    assert_eq!(observed.peak_bytes, layout.size());
}

fn text(capacity: usize) {
    let ((), observed) = craft_alloc_probe::measure_peak(|| {
        let mut text = String::new();
        text.try_reserve_exact(capacity)
            .unwrap_or_else(|e| panic!("fixture string reserve: {e}"));
        assert_eq!(text.capacity(), capacity);
        let after_reserve = ALLOC.total();
        for _ in 0..capacity {
            text.push('x');
        }
        assert_eq!(ALLOC.total(), after_reserve);
        drop(text);
    });
    assert!(observed.valid);
    assert_eq!(observed.live_bytes, 0);
    assert_eq!(observed.peak_bytes, capacity);
}

fn main() {
    if std::env::args().any(|arg| arg == "--list") {
        println!("packed_layout_evidence: test");
        return;
    }
    // This is the first RandomState construction on the main thread of this binary.
    let ((), cold) = craft_alloc_probe::measure_peak(|| drop(HashMap::<usize, usize>::new()));
    assert!(cold.valid, "cold RandomState window: {cold:?}");
    assert_eq!(
        cold.peak_bytes, 0,
        "cold RandomState requested heap storage"
    );
    assert_eq!(cold.live_bytes, 0);
    println!("cold RandomState: {cold:?}");
    for n in [
        0, 1, 3, 4, 7, 8, 14, 15, 16, 28, 29, 56, 57, 112, 113, 896, 897,
    ] {
        let tables = map::<*const Nldm, [Option<TableRef>; 6]>(n, |i| i as *const Nldm);
        // FittedDelay pointer and Nldm pointer have identical size/alignment.
        assert_eq!(
            Layout::new::<*const FittedDelay>(),
            Layout::new::<*const Nldm>()
        );
        let fits = map::<*const FittedDelay, u32>(n, |i| i as *const FittedDelay);
        vector::<CellRec>(n);
        vector::<PinRec>(n);
        vector::<ArcRec>(n);
        vector::<FittedDelay>(n);
        vector::<f64>(n);
        text(n);
        println!("entries={n} table_bytes={tables} fit_bytes={fits}");
    }
}
