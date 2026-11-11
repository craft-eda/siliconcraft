//! Fixed-tree reduction.

use rayon::prelude::*;

/// Default leaf size. A data partition, never derived from the thread count.
pub const GRAIN: usize = 4096;

/// Reduces `items` with a tree that depends only on `items.len()` and `grain`.
///
/// Leaves are `items.chunks(grain)` mapped by `leaf`. Each level then combines
/// `(level[2i], level[2i+1])`, and an odd last element moves up unchanged, until one
/// value is left. The result is bit-identical at any thread count, also for floats.
/// A `grain` of 0 is treated as 1. Returns `None` for empty input.
pub fn tree_reduce<T: Sync, R: Send>(
    items: &[T],
    grain: usize,
    leaf: impl Fn(&[T]) -> R + Sync,
    combine: impl Fn(R, R) -> R + Sync,
) -> Option<R> {
    debug_assert!(
        !crate::pool::is_serial(),
        "`tree_reduce` is not one of the blocks a `serial` scope covers"
    );
    let mut level: Vec<R> = items.par_chunks(grain.max(1)).map(&leaf).collect();
    while level.len() > 1 {
        let mut pairs = Vec::with_capacity(level.len().div_ceil(2));
        let mut it = level.into_iter();
        while let Some(a) = it.next() {
            pairs.push((a, it.next()));
        }
        level = pairs
            .into_par_iter()
            .map(|(a, b)| match b {
                Some(b) => combine(a, b),
                None => a,
            })
            .collect();
    }
    level.pop()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::determinism_check;
    use crate::testing::splitmix64;
    use proptest::prelude::*;

    #[test]
    fn tree_shape() {
        let items: Vec<String> = "abcde".chars().map(String::from).collect();
        let r = tree_reduce(&items, 2, <[String]>::concat, |a, b| format!("({a}{b})"));
        assert_eq!(r.as_deref(), Some("((abcd)e)"));
    }

    #[test]
    fn tree_empty_is_none() {
        let items: [u8; 0] = [];
        assert_eq!(tree_reduce(&items, 4, <[u8]>::len, |a, b| a + b), None);
    }

    #[test]
    fn tree_float_sum_is_thread_invariant() {
        let mut s = 7_u64;
        let data: Vec<f64> = (0..100_003)
            .map(|_| {
                let r = splitmix64(&mut s);
                #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
                let m = (r >> 11) as f64 / (1_u64 << 53) as f64 - 0.5;
                #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
                let e = (r & 0x3f) as i32 - 32;
                m * 2.0_f64.powi(e)
            })
            .collect();
        let bits = determinism_check(|| {
            tree_reduce(&data, GRAIN, |c| c.iter().sum::<f64>(), |a, b| a + b)
                .unwrap()
                .to_bits()
        });
        assert_ne!(bits, 0);
    }

    proptest! {
        #![proptest_config(ProptestConfig::default())]
        #[test]
        fn tree_int_sum_matches_serial(len in 0_usize..5_000, grain in 0_usize..300, seed in any::<u64>()) {
            let mut s = seed;
            let data: Vec<u64> = (0..len).map(|_| splitmix64(&mut s)).collect();
            let serial = data.iter().fold(0_u64, |a, &b| a.wrapping_add(b));
            let tree = tree_reduce(
                &data,
                grain,
                |c| c.iter().fold(0_u64, |a, &b| a.wrapping_add(b)),
                u64::wrapping_add,
            );
            prop_assert_eq!(tree.unwrap_or(0), serial);
            prop_assert_eq!(tree.is_none(), len == 0);
        }
    }
}
