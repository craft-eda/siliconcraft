//! A header must not make the reader allocate by its counts. A counting allocator records the
//! largest single allocation of a read.
#![allow(
    unsafe_code,
    reason = "a counting global allocator; it only forwards to the system allocator"
)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

use sc_bit::aiger::read;

struct Counting;

static LARGEST: AtomicUsize = AtomicUsize::new(0);

// SAFETY: every call forwards its arguments unchanged to `System`, which upholds the
// `GlobalAlloc` contract; the counter only reads sizes.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        LARGEST.fetch_max(layout.size(), Ordering::Relaxed);
        // SAFETY: same layout as the caller's.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: `ptr` and `layout` come from a matching `alloc` of `System`.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        LARGEST.fetch_max(new_size, Ordering::Relaxed);
        // SAFETY: `ptr` and `layout` come from a matching `alloc` of `System`.
        unsafe { System.realloc(ptr, layout, new_size) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        LARGEST.fetch_max(layout.size(), Ordering::Relaxed);
        // SAFETY: same layout as the caller's.
        unsafe { System.alloc_zeroed(layout) }
    }
}

#[global_allocator]
static ALLOC: Counting = Counting;

/// The largest single allocation of `read(data)`.
fn largest(data: &[u8]) -> (usize, bool) {
    LARGEST.store(0, Ordering::Relaxed);
    let ok = read(data, "t").is_ok();
    (LARGEST.load(Ordering::Relaxed), ok)
}

/// One test function, so that no other thread allocates while a read is measured.
#[test]
fn huge_max_var_no_allocation() {
    const MIB: usize = 1 << 20;
    // The largest M the reader accepts, with nothing defined.
    let (max, ok) = largest(b"aag 2147483647 0 0 0 0\n");
    assert!(ok);
    assert!(max < MIB, "largest allocation {max}");
    let a = read(b"aag 2147483647 0 0 0 0\n", "t").unwrap();
    assert_eq!(a.max_var, 2_147_483_647);
    assert!(a.inputs.is_empty() && a.latches.is_empty());
    assert!(a.outputs.is_empty() && a.ands.is_empty());
    // Huge counts in a tiny file, ASCII and binary: refused, without a large allocation.
    for data in [
        &b"aag 2147483647 2147483647 0 0 0\n"[..],
        b"aag 2147483647 0 2147483647 2147483647 0\n",
        b"aig 2147483647 2147483647 0 0 0\n",
        b"aig 2147483647 0 0 0 2147483647\n",
        b"aag 0 0 0 0 0 0 0 4294967295 0\n",
    ] {
        let (max, ok) = largest(data);
        assert!(!ok);
        assert!(max < MIB, "largest allocation {max} for {data:?}");
    }
}
