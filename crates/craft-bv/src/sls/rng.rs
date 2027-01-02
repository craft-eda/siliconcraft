//! The random numbers of the search: a `SplitMix64` stream with a fixed seed.

use craft_core::rng::step;

use crate::value::{Bv, limbs_of};

/// A stream of random numbers. The same seed gives the same stream.
#[derive(Clone, Copy, Debug)]
pub struct Rng(u64);

impl Rng {
    /// The stream of a seed.
    #[must_use]
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }

    /// The next 64 bits.
    pub fn word(&mut self) -> u64 {
        step(&mut self.0)
    }

    /// A number below `n`, which is not 0.
    pub fn below(&mut self, n: u64) -> u64 {
        self.word() % n
    }

    /// A number in `lo..=hi`.
    pub fn between(&mut self, lo: u64, hi: u64) -> u64 {
        lo + self.below(hi - lo + 1)
    }

    /// True with probability `per_mille / 1000`.
    pub fn chance(&mut self, per_mille: u64) -> bool {
        self.below(1000) < per_mille
    }

    /// A fair coin.
    pub fn flip(&mut self) -> bool {
        self.word() >> 63 == 1
    }

    /// A value of `width` bits with random bits.
    pub fn bv(&mut self, width: u32) -> Bv {
        let limbs = (0..limbs_of(width)).map(|_| self.word()).collect();
        Bv::from_limbs(width, limbs)
    }

    /// A value in `lo..=hi`, for `lo <= hi`.
    pub fn bv_between(&mut self, lo: &Bv, hi: &Bv) -> Bv {
        let w = lo.width();
        let span = hi.sub(lo);
        if span.is_ones() {
            return self.bv(w);
        }
        let count = span.add(&Bv::from_u64(w, 1));
        lo.add(&self.bv(w).urem(&count))
    }
}
