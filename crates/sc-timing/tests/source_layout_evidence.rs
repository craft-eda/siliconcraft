//! Concrete boundary-port map and hierarchy backing layout evidence.
use craft_core::id::ModuleId;
use std::alloc::Layout;
use std::collections::HashMap;
use std::mem::{align_of, size_of};

#[global_allocator]
static ALLOC: craft_alloc_probe::Counting = craft_alloc_probe::Counting::new();

fn predicted(entries: usize, group: usize) -> usize {
    type Entry = ((ModuleId, u32, i32), u32);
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
    let align = align_of::<Entry>().max(group);
    let offset = (size_of::<Entry>() * buckets + align - 1) & !(align - 1);
    Layout::from_size_align(offset + buckets + group, align)
        .unwrap_or_else(|e| panic!("fixture layout: {e}"))
        .size()
}
fn vector<T>(n: usize) {
    let ((), seen) = craft_alloc_probe::measure_peak(|| {
        let mut v = Vec::<T>::new();
        v.try_reserve_exact(n)
            .unwrap_or_else(|e| panic!("fixture vector: {e}"));
        assert_eq!(v.capacity(), n);
        std::hint::black_box(&v);
        drop(v);
    });
    assert!(seen.valid);
    assert_eq!(seen.live_bytes, 0);
    assert_eq!(
        seen.peak_bytes,
        craft_db::accounting::fresh_vec_layout::<T>(n)
            .unwrap_or_else(|e| panic!("fixture vector layout: {e}"))
            .size()
    );
}
fn main() {
    if std::env::args().any(|s| s == "--list") {
        println!("source_layout_evidence: test");
        return;
    }
    let ((), cold) =
        craft_alloc_probe::measure_peak(|| drop(HashMap::<(ModuleId, u32, i32), u32>::new()));
    assert!(cold.valid);
    assert_eq!(cold.peak_bytes, 0);
    assert_eq!(cold.live_bytes, 0);
    println!("cold boundary map: {cold:?}");
    for n in [
        0, 1, 3, 4, 7, 8, 14, 15, 16, 28, 29, 56, 57, 112, 113, 896, 897,
    ] {
        let ((), seen) = craft_alloc_probe::measure_peak(|| {
            let mut map = HashMap::new();
            map.try_reserve(n)
                .unwrap_or_else(|e| panic!("fixture map: {e}"));
            let allocated = ALLOC.total();
            for i in 0..u32::try_from(n).unwrap_or_else(|e| panic!("fixture count: {e}")) {
                map.insert((ModuleId::new(i), i, i32::MIN), i);
            }
            assert_eq!(ALLOC.total(), allocated, "insertion allocated at {n}");
            assert_eq!(map.len(), n);
            drop(map);
        });
        assert!(seen.valid);
        assert_eq!(seen.live_bytes, 0);
        assert!(seen.peak_bytes == predicted(n, 8) || seen.peak_bytes == predicted(n, 16));
        let bound = craft_db::accounting::fresh_hash_map_layout::<(ModuleId, u32, i32), u32>(n)
            .unwrap_or_else(|e| panic!("fixture map layout: {e}"))
            .size();
        assert!(seen.peak_bytes <= bound);
        vector::<Option<String>>(n);
        vector::<Vec<u32>>(n);
        vector::<usize>(n);
        vector::<ModuleId>(n);
        vector::<u32>(n);
        println!(
            "boundary entries={n} measured={} bound={bound}",
            seen.peak_bytes
        );
    }
}
