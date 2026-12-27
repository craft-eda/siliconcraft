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

#[cfg(test)]
mod tests {
    use super::{find, union};
    use rayon::prelude::*;
    use std::sync::atomic::AtomicU32;

    fn parents(n: u32) -> Vec<AtomicU32> {
        (0..n).map(AtomicU32::new).collect()
    }

    #[test]
    fn a_union_links_to_the_lowest_node_whatever_the_order() {
        let p = parents(6);
        union(&p, 4, 5);
        union(&p, 2, 5);
        union(&p, 3, 3);
        union(&p, 0, 2);
        assert_eq!([5, 4, 3, 1].map(|i| find(&p, i)), [0, 0, 3, 1]);
    }

    #[test]
    fn parallel_unions_end_in_one_piece_with_the_lowest_root() {
        let n = 10_000;
        let p = parents(n);
        (1..n)
            .into_par_iter()
            .rev()
            .for_each(|i| union(&p, i - 1, i));
        assert!((0..n).all(|i| find(&p, i) == 0));
    }
}
