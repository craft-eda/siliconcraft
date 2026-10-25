//! Fixed-point accumulation: integer addition is associative, so the result does not
//! depend on the order of additions.

use std::sync::atomic::{AtomicI64, Ordering};

use sc_core::geom::Dbu;

/// A declared fixed-point scale of `frac_bits` fractional bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FixedScale {
    frac_bits: u32,
}

impl FixedScale {
    /// The scale `2^frac_bits`. `None` above 62 bits.
    #[must_use]
    pub fn new(frac_bits: u32) -> Option<FixedScale> {
        (frac_bits <= 62).then_some(FixedScale { frac_bits })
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
        let scaled = (x * 2.0_f64.powi(i32::try_from(self.frac_bits).ok()?)).round_ties_even();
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
        f / 2.0_f64.powi(i32::try_from(self.frac_bits).unwrap_or(62))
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

/// Fixed-point bins that many threads add into. The result is order independent.
#[derive(Debug)]
pub struct FixedAccum {
    bins: Vec<AtomicI64>,
}

impl FixedAccum {
    /// `len` bins, all zero.
    #[must_use]
    pub fn new(len: usize) -> FixedAccum {
        FixedAccum {
            bins: (0..len).map(|_| AtomicI64::new(0)).collect(),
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
        self.bins.into_iter().map(AtomicI64::into_inner).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::determinism_check;
    use crate::testing::splitmix64;
    use rayon::prelude::*;

    fn sc(n: u32) -> FixedScale {
        FixedScale::new(n).unwrap()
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
