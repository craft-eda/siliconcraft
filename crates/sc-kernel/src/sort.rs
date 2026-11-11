//! Stable parallel sort.

use std::cmp::Ordering;

use rayon::prelude::*;

/// Sorts `v` with `cmp`. The sort is stable, so equal items keep their input order, and
/// the result is the same at any thread count. Compare floats with `f64::total_cmp`.
pub fn sort_by<T: Send>(v: &mut [T], cmp: impl Fn(&T, &T) -> Ordering + Sync) {
    if crate::pool::is_serial() {
        v.sort_by(cmp);
        return;
    }
    v.par_sort_by(cmp);
}

/// Sorts `v` by `key`. The sort is stable, so equal keys keep their input order, and
/// the result is the same at any thread count. Use `f64::total_cmp` based keys for floats.
pub fn sort_by_key<T: Send, K: Ord>(v: &mut [T], key: impl Fn(&T) -> K + Sync) {
    if crate::pool::is_serial() {
        v.sort_by(|a, b| key(a).cmp(&key(b)));
        return;
    }
    v.par_sort_by(|a, b| key(a).cmp(&key(b)));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::determinism_check;

    #[test]
    fn sort_is_stable_and_thread_invariant() {
        let sorted = determinism_check(|| {
            let mut v: Vec<(u32, u32)> = (0..1_000_000_u32).map(|i| (i % 97, i)).collect();
            sort_by_key(&mut v, |p| p.0);
            v
        });
        for w in sorted.windows(2) {
            assert!(w[0].0 <= w[1].0);
            if w[0].0 == w[1].0 {
                assert!(w[0].1 < w[1].1);
            }
        }
    }

    #[test]
    fn sort_by_orders_floats_totally() {
        let mut v = [2.0_f64, f64::NAN, -0.0, 0.0, f64::NEG_INFINITY, 1.0];
        sort_by(&mut v, f64::total_cmp);
        assert_eq!(v[0], f64::NEG_INFINITY);
        assert!(v[5].is_nan());
        assert!(v[1].is_sign_negative() && v[1] == 0.0);
    }
}
