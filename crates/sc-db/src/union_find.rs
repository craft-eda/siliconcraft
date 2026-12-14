//! A union-find over atomic parents, for components found in parallel.
//!
//! `parent[i]` starts as `i`. [`union`] always puts the larger root under the smaller one, so the
//! partition, and the root of each set (its least member), are the same whatever the order or the
//! thread count of the joins. [`find`] shortens the path as it goes; a lost race only leaves a
//! longer path.

use std::sync::atomic::{AtomicU32, Ordering};

/// The root of the set of `i`, shortening the path on the way.
#[must_use]
pub fn find(p: &[AtomicU32], mut i: u32) -> u32 {
    loop {
        let q = p[i as usize].load(Ordering::Relaxed);
        if q == i {
            return i;
        }
        let g = p[q as usize].load(Ordering::Relaxed);
        if g != q {
            let _ = p[i as usize].compare_exchange_weak(q, g, Ordering::Relaxed, Ordering::Relaxed);
        }
        i = g;
    }
}

/// Joins the sets of `a` and `b`, the larger root under the smaller: the root of a set is its
/// least member whatever the order of the joins.
pub fn union(p: &[AtomicU32], a: u32, b: u32) {
    loop {
        let (ra, rb) = (find(p, a), find(p, b));
        if ra == rb {
            return;
        }
        let (lo, hi) = (ra.min(rb), ra.max(rb));
        if p[hi as usize]
            .compare_exchange(hi, lo, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
        {
            return;
        }
    }
}
