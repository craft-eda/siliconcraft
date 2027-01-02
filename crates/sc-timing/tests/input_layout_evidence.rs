//! Concrete input name-map layouts, with cold `RandomState` outside the test harness.
use craft_core::id::LibCellId;
use craft_db::library::PinDirection;
use std::alloc::Layout;
use std::collections::HashMap;
use std::mem::{align_of, size_of};

#[global_allocator]
static ALLOC: craft_alloc_probe::Counting = craft_alloc_probe::Counting::new();

type PinMap<'a> = HashMap<&'a str, (u16, PinDirection)>;
type MasterMap<'a> = HashMap<LibCellId, PinMap<'a>>;

fn predicted<K, V>(entries: usize, group: usize) -> usize {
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
    let align = align_of::<(K, V)>().max(group);
    let offset = (size_of::<(K, V)>() * buckets + align - 1) & !(align - 1);
    Layout::from_size_align(offset + buckets + group, align)
        .unwrap_or_else(|e| panic!("fixture construction: {e:?}"))
        .size()
}
fn evidence<K: Eq + std::hash::Hash, V>(n: usize, entry: impl Fn(usize) -> (K, V)) -> usize {
    let ((), seen) = craft_alloc_probe::measure_peak(|| {
        let mut map = HashMap::new();
        map.try_reserve(n)
            .unwrap_or_else(|e| panic!("fixture construction: {e:?}"));
        let allocated = ALLOC.total();
        for i in 0..n {
            let (k, v) = entry(i);
            map.insert(k, v);
        }
        assert_eq!(map.len(), n);
        assert_eq!(ALLOC.total(), allocated, "insertion allocated at {n}");
        drop(map);
    });
    assert!(seen.valid);
    assert_eq!(seen.live_bytes, 0);
    assert!(
        seen.peak_bytes == predicted::<K, V>(n, 8) || seen.peak_bytes == predicted::<K, V>(n, 16)
    );
    assert!(
        seen.peak_bytes
            <= craft_db::accounting::fresh_hash_map_layout::<K, V>(n)
                .unwrap_or_else(|e| panic!("fixture construction: {e:?}"))
                .size()
    );
    seen.peak_bytes
}
fn vector<T>(n: usize) {
    let ((), seen) = craft_alloc_probe::measure_peak(|| {
        let mut v = Vec::<T>::new();
        v.try_reserve_exact(n)
            .unwrap_or_else(|e| panic!("fixture construction: {e:?}"));
        assert_eq!(v.capacity(), n);
        std::hint::black_box(&v);
        drop(v);
    });
    assert!(seen.valid);
    assert_eq!(seen.live_bytes, 0);
    assert_eq!(
        seen.peak_bytes,
        craft_db::accounting::fresh_vec_layout::<T>(n)
            .unwrap_or_else(|e| panic!("fixture construction: {e:?}"))
            .size()
    );
}
fn main() {
    if std::env::args().any(|s| s == "--list") {
        println!("input_layout_evidence: test");
        return;
    }
    let ((), cold) = craft_alloc_probe::measure_peak(|| drop(MasterMap::new()));
    assert!(cold.valid);
    assert_eq!(cold.peak_bytes, 0);
    assert_eq!(cold.live_bytes, 0);
    println!("cold input maps: {cold:?}");
    let names: Vec<String> = (0..897).map(|i| i.to_string()).collect();
    for n in [
        0, 1, 3, 4, 7, 8, 14, 15, 16, 28, 29, 56, 57, 112, 113, 896, 897,
    ] {
        let outer = evidence(n, |i| {
            (
                LibCellId::new(
                    u32::try_from(i).unwrap_or_else(|e| panic!("fixture construction: {e:?}")),
                ),
                PinMap::new(),
            )
        });
        let inner = evidence(n, |i| {
            (
                names[i].as_str(),
                (
                    u16::try_from(i).unwrap_or_else(|e| panic!("fixture construction: {e:?}")),
                    PinDirection::Input,
                ),
            )
        });
        vector::<sc_timing::source::SrcPinRec>(n);
        vector::<sc_timing::source::SrcNet>(n);
        vector::<sc_timing::source::SrcCell>(n);
        vector::<sc_timing::source::SrcPin>(n);
        vector::<usize>(n);
        vector::<(usize, sc_timing::source::SrcPin)>(n);
        vector::<Option<sc_timing::source::SrcPin>>(n);
        vector::<u32>(n);
        vector::<(u32, (u16, u32))>(n);
        println!(
            "graph index entries={n} source_ids={} positions={} cell_pairs={}",
            n * size_of::<sc_timing::source::SrcPin>(),
            n * size_of::<u32>(),
            n * size_of::<(u32, (u16, u32))>()
        );
        println!("input entries={n} master={outer} pin={inner}");
    }
}
