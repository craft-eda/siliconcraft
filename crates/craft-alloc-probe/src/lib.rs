//! A counting global allocator for tests.
//!
//! [`Counting`] forwards every call to the system allocator and records the largest size that
//! was requested at once. The `unsafe` of the [`GlobalAlloc`] impl is the only `unsafe` in this
//! crate, and users need none.
#![allow(
    unsafe_code,
    reason = "the one audited GlobalAlloc impl; it only forwards to the system allocator"
)]

pub mod harness;
mod live;

pub use live::Live;

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

mod peak;
pub mod process;
pub use peak::{PeakMeasurement, current_live_bytes, measure_peak};

/// A global allocator that records the largest single allocation.
///
/// ```ignore
/// #[global_allocator]
/// static A: craft_alloc_probe::Counting = craft_alloc_probe::Counting::new();
/// ```
#[derive(Debug, Default)]
pub struct Counting {
    largest: AtomicUsize,
    total: AtomicUsize,
}

impl Counting {
    /// A counter that has seen no allocation.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            largest: AtomicUsize::new(0),
            total: AtomicUsize::new(0),
        }
    }

    /// Forgets the sizes seen so far.
    pub fn reset(&self) {
        self.largest.store(0, Ordering::Relaxed);
        self.total.store(0, Ordering::Relaxed);
    }

    /// The sum of the sizes, in bytes, of all allocations and reallocations since the last
    /// [`reset`](Self::reset). It counts requested bytes and ignores frees.
    #[must_use]
    pub fn total(&self) -> usize {
        self.total.load(Ordering::Relaxed)
    }

    /// The largest size, in bytes, of one allocation or reallocation since the last
    /// [`reset`](Self::reset).
    #[must_use]
    pub fn largest(&self) -> usize {
        self.largest.load(Ordering::Relaxed)
    }

    fn note(&self, size: usize) {
        self.largest.fetch_max(size, Ordering::Relaxed);
        self.total.fetch_add(size, Ordering::Relaxed);
    }
}

// SAFETY: every method forwards its arguments unchanged to `System`, which upholds the
// `GlobalAlloc` contract; the counter only reads sizes.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        self.note(layout.size());
        let ticket = process::alloc_begin(layout);
        // SAFETY: the caller's layout, unchanged.
        let pointer = unsafe { System.alloc(layout) };
        process::alloc_finish(ticket, pointer);
        peak::allocated(pointer, layout.size());
        pointer
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        peak::deallocated(ptr, layout.size());
        let ticket = process::free_begin(ptr, layout);
        // SAFETY: `ptr` and `layout` come from a matching call on `System`.
        unsafe { System.dealloc(ptr, layout) }
        process::free_finish(ticket);
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        self.note(new_size);
        let tickets = process::realloc_begin(ptr, layout, new_size);
        // SAFETY: `ptr` and `layout` come from a matching call on `System`.
        let pointer = unsafe { System.realloc(ptr, layout, new_size) };
        process::realloc_finish(tickets, pointer);
        peak::reallocated(ptr, layout.size(), pointer, new_size);
        pointer
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        self.note(layout.size());
        let ticket = process::alloc_begin(layout);
        // SAFETY: the caller's layout, unchanged.
        let pointer = unsafe { System.alloc_zeroed(layout) };
        process::alloc_finish(ticket, pointer);
        peak::allocated(pointer, layout.size());
        pointer
    }
}
