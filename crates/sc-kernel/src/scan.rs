//! Parallel exclusive prefix sum.

use rayon::prelude::*;

use crate::reduce::GRAIN;

/// The exclusive prefix sum of `counts`, with `counts.len() + 1` entries. The first
/// entry is 0 and the last is the total. Returns `None` when the total exceeds
/// `u32::MAX`.
///
/// Chunks of [`GRAIN`] items are summed in parallel, the chunk sums are scanned
/// serially, then each chunk is filled in parallel. The result does not depend on the
/// thread count.
#[must_use]
pub fn exclusive_scan(counts: &[u32]) -> Option<Vec<u32>> {
    debug_assert!(
        !crate::pool::is_serial(),
        "`exclusive_scan` is not one of the blocks a `serial` scope covers"
    );
    let sums: Vec<u64> = counts
        .par_chunks(GRAIN)
        .map(|c| c.iter().map(|&x| u64::from(x)).sum::<u64>())
        .collect();
    let mut starts = Vec::with_capacity(sums.len());
    let mut acc = 0_u32;
    for s in sums {
        starts.push(acc);
        acc = acc.checked_add(u32::try_from(s).ok()?)?;
    }
    let mut out = vec![0_u32; counts.len() + 1];
    out[1..]
        .par_chunks_mut(GRAIN)
        .zip(counts.par_chunks(GRAIN))
        .zip(starts.par_iter())
        .for_each(|((dst, src), &start)| {
            let mut run = start;
            for (d, &c) in dst.iter_mut().zip(src) {
                // Every partial sum is at most the total, which fits in `u32`.
                run += c;
                *d = run;
            }
        });
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::determinism_check;
    use crate::testing::splitmix64;
    use proptest::prelude::*;

    #[test]
    fn scan_basic() {
        assert_eq!(exclusive_scan(&[3, 0, 2]), Some(vec![0, 3, 3, 5]));
        assert_eq!(exclusive_scan(&[]), Some(vec![0]));
    }

    #[test]
    fn scan_overflow() {
        assert_eq!(exclusive_scan(&[u32::MAX, 1]), None);
        assert_eq!(exclusive_scan(&[u32::MAX]), Some(vec![0, u32::MAX]));
    }

    #[test]
    fn scan_overflow_across_chunks() {
        let mut v = vec![0_u32; GRAIN * 3];
        v[0] = u32::MAX;
        v[GRAIN * 2] = 1;
        assert_eq!(exclusive_scan(&v), None);
    }

    #[test]
    fn scan_is_thread_invariant() {
        let mut s = 11_u64;
        #[allow(clippy::cast_possible_truncation)]
        let counts: Vec<u32> = (0..300_000)
            .map(|_| (splitmix64(&mut s) & 15) as u32)
            .collect();
        let r = determinism_check(|| exclusive_scan(&counts));
        assert_eq!(r.map(|v| v.len()), Some(300_001));
    }

    fn serial_scan(counts: &[u32]) -> Option<Vec<u32>> {
        let mut out = vec![0_u32];
        let mut acc = 0_u32;
        for &c in counts {
            acc = acc.checked_add(c)?;
            out.push(acc);
        }
        Some(out)
    }

    proptest! {
        #![proptest_config(ProptestConfig::default())]
        #[test]
        fn scan_matches_serial(len in 0_usize..20_000, wide in any::<bool>(), seed in any::<u64>()) {
            let mut s = seed;
            #[allow(clippy::cast_possible_truncation)]
            let counts: Vec<u32> = (0..len)
                .map(|_| {
                    let r = splitmix64(&mut s);
                    if wide { (r >> 32) as u32 } else { (r & 0xffff) as u32 }
                })
                .collect();
            prop_assert_eq!(exclusive_scan(&counts), serial_scan(&counts));
        }
    }
}
