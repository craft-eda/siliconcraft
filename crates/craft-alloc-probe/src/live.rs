//! A global allocator that counts the bytes that are alive.
#![allow(
    unsafe_code,
    reason = "the one audited GlobalAlloc impl; it only forwards to the system allocator"
)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};

/// A global allocator that counts the bytes that are alive, for a measurement of memory.
///
/// Counting is off until [`start`](Self::start), so a program pays one relaxed atomic load per
/// call outside a measurement. Bytes allocated while it is off and freed while it is on make
/// [`live`](Self::live) fall; read differences of it, never its absolute value.
///
/// ```ignore
/// #[global_allocator]
/// static A: craft_alloc_probe::Live = craft_alloc_probe::Live::new();
/// ```
#[derive(Debug, Default)]
pub struct Live {
    on: AtomicBool,
    now: AtomicIsize,
    peak: AtomicIsize,
}

impl Live {
    /// A counter that is off.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            on: AtomicBool::new(false),
            now: AtomicIsize::new(0),
            peak: AtomicIsize::new(0),
        }
    }

    /// Starts counting.
    pub fn start(&self) {
        self.on.store(true, Ordering::Relaxed);
    }

    /// Stops counting. The totals stay.
    pub fn stop(&self) {
        self.on.store(false, Ordering::Relaxed);
    }

    /// The bytes alive now, counted from the calls since [`start`](Self::start); a difference
    /// of two reads is what a measurement uses.
    #[must_use]
    pub fn live(&self) -> isize {
        self.now.load(Ordering::Relaxed)
    }

    /// The largest value [`live`](Self::live) had since [`reset_peak`](Self::reset_peak).
    #[must_use]
    pub fn peak(&self) -> isize {
        self.peak.load(Ordering::Relaxed)
    }

    /// Sets the peak to the bytes alive now.
    pub fn reset_peak(&self) {
        self.peak.store(self.live(), Ordering::Relaxed);
    }

    fn add(&self, delta: isize) {
        if self.on.load(Ordering::Relaxed) {
            let now = self.now.fetch_add(delta, Ordering::Relaxed) + delta;
            self.peak.fetch_max(now, Ordering::Relaxed);
        }
    }
}

fn signed(size: usize) -> isize {
    isize::try_from(size).unwrap_or(isize::MAX)
}

// SAFETY: every method forwards its arguments unchanged to `System`, which upholds the
// `GlobalAlloc` contract; the counter only reads sizes.
unsafe impl GlobalAlloc for Live {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        self.add(signed(layout.size()));
        // SAFETY: the caller's layout, unchanged.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        self.add(-signed(layout.size()));
        // SAFETY: `ptr` and `layout` come from a matching call on `System`.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        self.add(signed(new_size) - signed(layout.size()));
        // SAFETY: `ptr` and `layout` come from a matching call on `System`.
        unsafe { System.realloc(ptr, layout, new_size) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        self.add(signed(layout.size()));
        // SAFETY: the caller's layout, unchanged.
        unsafe { System.alloc_zeroed(layout) }
    }
}
