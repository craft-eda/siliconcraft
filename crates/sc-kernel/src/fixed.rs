//! Fixed-point accumulation: integer addition is associative, so the result does not
//! depend on the order of additions.

use std::sync::atomic::{AtomicI64, Ordering};

use rayon::prelude::*;

use sc_core::geom::Dbu;

/// A declared fixed-point scale of `frac_bits` fractional bits.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FixedScale {
    frac_bits: u32,
    /// `2^frac_bits`, exact in `f64` up to `2^62`.
    scale: f64,
}

impl FixedScale {
    /// The scale `2^frac_bits`. `None` above 62 bits.
    #[must_use]
    pub const fn new(frac_bits: u32) -> Option<FixedScale> {
        if frac_bits > 62 {
            return None;
        }
        #[allow(clippy::cast_precision_loss, reason = "a power of two is exact in f64")]
        let scale = (1_u64 << frac_bits) as f64;
        Some(FixedScale { frac_bits, scale })
    }

    /// Number of fractional bits.
    #[must_use]
    pub fn frac_bits(self) -> u32 {
        self.frac_bits
    }

    /// Converts to fixed point, rounding half to even. `None` for non-finite input or a
    /// value outside the `i64` range.
    #[must_use]
    pub fn to_fixed(self, x: f64) -> Option<i64> {
        let scaled = (x * self.scale).round_ties_even();
        // -2^63 is exact in f64; 2^63 is the first value above the i64 range.
        if scaled.is_finite()
            && (-9_223_372_036_854_775_808.0..9_223_372_036_854_775_808.0).contains(&scaled)
        {
            #[allow(clippy::cast_possible_truncation, reason = "range checked above")]
            Some(scaled as i64)
        } else {
            None
        }
    }

    /// Converts back to `f64`.
    #[must_use]
    pub fn to_f64(self, v: i64) -> f64 {
        #[allow(
            clippy::cast_precision_loss,
            reason = "fixed point to float is lossy by design"
        )]
        let f = v as f64;
        f / self.scale
    }

    /// Converts a sum of fixed-point values held in 128 bits back to `f64`.
    #[must_use]
    pub fn to_f64_wide(self, v: i128) -> f64 {
        #[allow(
            clippy::cast_precision_loss,
            reason = "fixed point to float is lossy by design"
        )]
        let f = v as f64;
        f / self.scale
    }
}

/// Adds two fixed-point values with wrapping. Overflow is a bug: debug builds assert.
#[must_use]
pub fn fixed_add(a: i64, b: i64) -> i64 {
    debug_assert!(a.checked_add(b).is_some(), "fixed-point overflow");
    a.wrapping_add(b)
}

/// Rounds to database units, half to even. `None` when non-finite or outside `i32`.
#[must_use]
pub fn round_dbu(x: f64) -> Option<Dbu> {
    let r = x.round_ties_even();
    if r.is_finite() && r >= f64::from(Dbu::MIN) && r <= f64::from(Dbu::MAX) {
        #[allow(clippy::cast_possible_truncation, reason = "range checked above")]
        Some(r as Dbu)
    } else {
        None
    }
}

/// The fewest bins a task of [`FixedAccum::new`] and [`FixedAccum::into_vec`] clears or reads.
const PAR_BINS: usize = 1 << 14;

/// Fixed-point bins that many threads add into. The result is order independent.
#[derive(Debug)]
pub struct FixedAccum {
    bins: Vec<AtomicI64>,
}

impl FixedAccum {
    /// `len` bins, all zero.
    #[must_use]
    pub fn new(len: usize) -> FixedAccum {
        if crate::pool::is_serial() {
            return FixedAccum {
                bins: (0..len).map(|_| AtomicI64::new(0)).collect(),
            };
        }
        // Large maps are cleared on the pool: the order of the bins is the index order.
        FixedAccum {
            bins: (0..len)
                .into_par_iter()
                .with_min_len(PAR_BINS)
                .map(|_| AtomicI64::new(0))
                .collect(),
        }
    }

    /// Adds `v` to bin `i` (wraps on overflow).
    ///
    /// # Panics
    ///
    /// When `i` is out of range.
    pub fn add(&self, i: usize, v: i64) {
        self.bins[i].fetch_add(v, Ordering::Relaxed);
    }

    /// The bin values.
    #[must_use]
    pub fn into_vec(self) -> Vec<i64> {
        if crate::pool::is_serial() {
            return self.bins.into_iter().map(AtomicI64::into_inner).collect();
        }
        self.bins
            .into_par_iter()
            .with_min_len(PAR_BINS)
            .map(AtomicI64::into_inner)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::determinism_check;
    use crate::testing::splitmix64;

    fn sc(n: u32) -> FixedScale {
        FixedScale::new(n).unwrap()
    }

    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "fixed-point overflow")]
    fn fixed_add_overflow_asserts_in_debug() {
        let _ = fixed_add(i64::MAX, 1);
    }

    #[test]
    fn a_wide_sum_converts_without_wrapping() {
        let s = sc(20);
        let one = i128::from(i64::MAX);
        assert_eq!(s.to_f64_wide(one * 2), 2.0 * s.to_f64(i64::MAX));
        assert_eq!(s.to_f64_wide(-one * 2), -2.0 * s.to_f64(i64::MAX));
    }

    #[test]
    fn fixed_scale_limit() {
        assert!(FixedScale::new(62).is_some());
        assert!(FixedScale::new(63).is_none());
    }

    #[test]
    fn ties_to_even() {
        assert_eq!(sc(0).to_fixed(0.5), Some(0));
        assert_eq!(sc(0).to_fixed(1.5), Some(2));
        assert_eq!(sc(0).to_fixed(2.5), Some(2));
        assert_eq!(sc(0).to_fixed(-2.5), Some(-2));
        assert_eq!(sc(1).to_fixed(0.25), Some(0));
        assert_eq!(sc(1).to_fixed(0.75), Some(2));
        assert_eq!(sc(1).to_f64(2), 1.0);
    }

    #[test]
    fn to_fixed_rejects() {
        assert_eq!(sc(0).to_fixed(f64::NAN), None);
        assert_eq!(sc(0).to_fixed(f64::INFINITY), None);
        assert_eq!(sc(0).to_fixed(1e30), None);
        assert_eq!(sc(62).to_fixed(4.0), None);
    }

    #[test]
    fn round_dbu_rejects() {
        assert_eq!(round_dbu(3e9), None);
        assert_eq!(round_dbu(f64::NAN), None);
        assert_eq!(round_dbu(2.5), Some(2));
    }

    #[test]
    fn a_large_accum_starts_at_zero_and_returns_its_bins() {
        let n = 5 * PAR_BINS + 3;
        let v = determinism_check(|| {
            let a = FixedAccum::new(n);
            for i in (0..n).step_by(7) {
                a.add(i, i64::try_from(i).unwrap() + 1);
            }
            a.into_vec()
        });
        assert_eq!(v.len(), n);
        for (i, x) in v.iter().enumerate() {
            let want = if i % 7 == 0 {
                i64::try_from(i).unwrap() + 1
            } else {
                0
            };
            assert_eq!(*x, want, "bin {i}");
        }
    }

    #[test]
    fn accum_is_thread_invariant() {
        let mut s = 99_u64;
        let vals: Vec<(usize, i64)> = (0..200_000)
            .map(|_| {
                let r = splitmix64(&mut s);
                #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
                ((r % 64) as usize, (r >> 32) as i64 - (1 << 31))
            })
            .collect();
        let mut serial = vec![0_i64; 64];
        for &(i, v) in &vals {
            serial[i] = serial[i].checked_add(v).unwrap();
        }
        let got = determinism_check(|| {
            let acc = FixedAccum::new(64);
            vals.par_iter().for_each(|&(i, v)| acc.add(i, v));
            acc.into_vec()
        });
        assert_eq!(got, serial);
        assert_eq!(fixed_add(1, 2), 3);
    }
}
